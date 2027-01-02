//! Chat history: the shell's past chats, read back from the session files the
//! engine already writes (`{config}/sessions/<id>.jsonl`, one per chat). The
//! History page lists, searches, renames and deletes them; opening one shows
//! its transcript, and the next message resumes it (`agent::serve`).
//!
//! Only the shell's own chats (ids starting `shell-`) show. The cabin keeps
//! its threads on its own History page, so no file has two writers.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use nyx_agent::perm::ConfigGuard;
use nyx_agent::{SessionInfo, ShownRow};
use nyx_core::wire::ThoughtSource;
use nyx_core::ProjectNode;
use serde::Serialize;

/// The shell's conversation ids (`newConversationId` in ui/src/Chat.tsx).
pub const PREFIX: &str = "shell-";
/// A search lists at most this many chats.
pub const SEARCH_CAP: usize = 200;
/// A reopened chat shows its newest lines up to this many; Show earlier
/// asks for more.
pub const LOAD_CAP: usize = 200;

pub const NOT_SHELL: &str = "That chat isn't one of this app's chats.";
pub const NO_NAME: &str = "Give the chat a name.";

/// One row on the History page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRow {
    pub id: String,
    pub title: String,
    /// Unix ms the chat started.
    pub created: u64,
    /// Unix ms of its last saved turn; the page groups and sorts by it.
    pub updated: u64,
    /// Pinned with `/pin` or the row's menu: it lists first.
    pub pinned: bool,
    /// The name of the project folder attached to the chat, for History's
    /// badge; none for a plain chat.
    pub project: Option<String>,
    /// The permanent Main chat: always pinned, and History offers no pin,
    /// rename or delete for it.
    pub main: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    User,
    Assistant,
    /// A run of tool steps: the text names them, [`Line::steps`] says what
    /// each one did.
    Tools,
    /// The model's thinking, saved where it was shown above the reply.
    Thought,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub role: Role,
    pub text: String,
    /// On a `Thought` line, how the provider gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ThoughtSource>,
    /// A `Tools` line's steps, in the order they ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ToolStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<nyx_core::chat_meta::ReplyRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<nyx_core::chat_meta::ReactionEntry>,
    /// A Creative Moments picture shared with this message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// One tool call a reopened chat shows again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStep {
    pub call_id: String,
    pub name: String,
    /// The call's arguments, cut at [`ARGUMENTS_CAP`].
    pub arguments: String,
    /// What the tool gave back, cut at [`OUTPUT_CAP`].
    pub output: String,
    pub status: StepStatus,
}

/// The live card's words for how a call ended, plus a call with no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    /// It gave a result. A chat saved before failures were kept says this of
    /// a failed call too.
    Completed,
    Failed,
    /// The chat stopped before its result was saved.
    Unfinished,
}

/// Characters of a call's arguments a reopened chat gets.
pub const ARGUMENTS_CAP: usize = 400;
/// Characters of a tool's result a reopened chat gets.
pub const OUTPUT_CAP: usize = 1_000;

fn preview(text: &str, cap: usize) -> String {
    match text.char_indices().nth(cap) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// A saved chat as the Chat page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub id: String,
    pub title: String,
    /// The newest lines, oldest first.
    pub lines: Vec<Line>,
    /// How many older lines were left out.
    pub earlier: usize,
}

fn shell_id(id: &str) -> Result<&str, String> {
    let id = id.trim();
    if id.starts_with(PREFIX) {
        Ok(id)
    } else {
        Err(NOT_SHELL.into())
    }
}

/// When the chat's file last changed, or its start time if that can't be read.
/// Never before the start: the file system's coarse clock can stamp a file
/// written in the same millisecond a few ms behind `now_ms`.
pub(crate) fn updated_ms(id: &str, created: u64) -> u64 {
    nyx_agent::session_file(id)
        .ok()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(created, |at| (at.as_millis() as u64).max(created))
}

fn row(id: &str, title: &str, created: u64) -> ChatRow {
    ChatRow {
        id: id.to_string(),
        title: title.to_string(),
        created,
        updated: updated_ms(id, created),
        pinned: false,
        project: None,
        main: false,
    }
}

const PINS_FILE: &str = "shell-pins.json";

/// The ids `/pin` has pinned, from `{config}/shell-pins.json`.
pub fn pinned_ids(config_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(config_dir.join(PINS_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

static PINS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static PINS_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_pins_atomic(config_dir: &Path, ids: &[String]) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string(ids).map_err(|e| e.to_string())?;
    let seq = PINS_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = config_dir.join(format!("{PINS_FILE}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, config_dir.join(PINS_FILE)).map_err(|e| e.to_string())?;
    Ok(())
}

/// `/pin`: pins the chat, or unpins it when it is pinned. True when it is
/// pinned now. A chat with no file yet can't be pinned.
pub fn toggle_pin(config_dir: &Path, id: &str) -> Result<bool, String> {
    let id = shell_id(id)?;
    crate::chat_tabs::refuse_main(config_dir, id)?;
    {
        let _config = ConfigGuard::set(config_dir);
        nyx_agent::load_session(id)?;
    }
    let _pin_guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut ids = pinned_ids(config_dir);
    let pinned = if let Some(at) = ids.iter().position(|p| p == id) {
        ids.remove(at);
        false
    } else {
        ids.push(id.to_string());
        true
    };
    write_pins_atomic(config_dir, &ids)?;
    Ok(pinned)
}

/// The shell's sessions in full, newest activity first. Call under a
/// `ConfigGuard`. A list of rows takes [`list`], which reads no turns.
fn shell_sessions() -> Vec<(ChatRow, SessionInfo)> {
    let found = nyx_agent::list_sessions()
        .into_iter()
        .filter(|info| info.id.starts_with(PREFIX))
        .map(|info| (row(&info.id, &info.title, info.created), info))
        .collect();
    marked(found)
}

/// Marks each row Main, pinned and with its attached project's name, then
/// sorts pins first and newest activity first.
fn marked<T>(mut found: Vec<(ChatRow, T)>) -> Vec<(ChatRow, T)> {
    let config_dir = nyx_agent::perm::config_dir();
    let pins = pinned_ids(&config_dir);
    let main = crate::chat_tabs::main_id(&config_dir);
    for (row, _) in &mut found {
        row.main = main.as_deref() == Some(row.id.as_str());
        row.pinned = row.main || pins.contains(&row.id);
        row.project = crate::projects::chat::name(&config_dir, &row.id);
    }
    found.sort_by(|(a, _), (b, _)| {
        b.pinned
            .cmp(&a.pinned)
            .then(b.updated.cmp(&a.updated))
            .then(a.id.cmp(&b.id))
    });
    found
}

/// The shell's chats as rows, from each file's first line alone: the tab
/// strip, History and Home ask for these every time they open.
pub fn list(config_dir: &Path) -> Vec<ChatRow> {
    let _config = ConfigGuard::set(config_dir);
    let found = nyx_agent::list_session_heads()
        .into_iter()
        .filter(|head| head.id.starts_with(PREFIX))
        .map(|head| (row(&head.id, &head.title, head.created), head))
        .collect();
    marked(found).into_iter().map(|(row, _)| row).collect()
}

/// Pulse card chats saved before they carried [`PREFIX`].
const OLD_PULSE_PREFIX: &str = "pulse-";
const PULSE_PREFIX: &str = "shell-pulse-";
/// The longest id a browser's chat may have.
const PULSE_ID_CAP: usize = 64;

/// Pulse card chats deleted in this run: the engine never writes those ids again.
static GONE_PULSE_CHATS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PULSE_MIGRATION: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The chat a Pulse card opens now: `base`, or the one that took its place
/// after `base` was deleted.
pub fn live_pulse_chat(config_dir: &Path, base: &str) -> String {
    migrate_pulse_chats(config_dir);
    let _config = ConfigGuard::set(config_dir);
    let nth = |n: usize| {
        if n == 1 {
            return base.to_string();
        }
        let tail = format!("__{n}");
        let mut id = base.to_string();
        id.truncate(PULSE_ID_CAP - tail.len());
        id + &tail
    };
    let trashed = trashed_ids(config_dir);
    let gone = GONE_PULSE_CHATS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let live = nyx_agent::list_session_heads()
        .into_iter()
        .filter(|head| head.id.starts_with(PULSE_PREFIX) && !trashed.contains(&head.id))
        .filter_map(|head| {
            if head.id == base {
                return Some((1, head.id));
            }
            let n: usize = head.id.rsplit_once("__")?.1.parse().ok()?;
            (n > 1 && nth(n) == head.id).then_some((n, head.id))
        })
        .max();
    if let Some((_, id)) = live {
        return id;
    }
    (1..)
        .map(nth)
        .find(|id| !trashed.contains(id) && !gone.contains(id))
        .unwrap_or_else(|| base.to_string())
}

/// Gives chats started from Pulse cards before they carried [`PREFIX`] the
/// id [`crate::pulse::card_chat_id`] mints now, once per run. A chat that
/// can't move stays where it was and is tried again next launch.
pub fn migrate_pulse_chats(config_dir: &Path) {
    let mut done = PULSE_MIGRATION.lock().unwrap_or_else(|e| e.into_inner());
    if done.iter().any(|dir| dir == config_dir) {
        return;
    }
    done.push(config_dir.to_path_buf());
    let _config = ConfigGuard::set(config_dir);
    let mut moved = false;
    for head in nyx_agent::list_session_heads() {
        let Some(card) = head.id.strip_prefix(OLD_PULSE_PREFIX) else {
            continue;
        };
        let new = crate::pulse::card_chat_id(card);
        moved |= nyx_core::mesh_chat::with_session_lock(config_dir, &head.id, || {
            move_chat(config_dir, &head.id, &new)
        })
        .is_ok();
    }
    if moved {
        nyx_agent::notify_history_changed();
        nyx_core::sync_signal::local_write();
    }
}

/// Moves one saved chat, its folder and its side files to the id `new`.
/// The transcript moves last, so a move cut short finishes on the next try.
fn move_chat(config_dir: &Path, old: &str, new: &str) -> Result<(), String> {
    let from = nyx_agent::session_file(old)?;
    let to = nyx_agent::session_file(new)?;
    if to.exists() {
        return Err(format!("{new} is already saved"));
    }
    let root = from.parent().ok_or("no sessions folder")?;
    let err = |e: std::io::Error| e.to_string();
    let modified = std::fs::metadata(&from)
        .and_then(|m| m.modified())
        .map_err(err)?;
    let raw = std::fs::read(&from).map_err(err)?;
    let raw = String::from_utf8_lossy(&raw);
    let (head, rest) = raw
        .trim_start_matches('\n')
        .split_once('\n')
        .ok_or("no session header")?;
    let mut head: serde_json::Value = serde_json::from_str(head).map_err(|e| e.to_string())?;
    head["id"] = new.into();
    if head["title"] == old {
        head["title"] = new.into();
    }
    // Saved messages name files in the chat's folder by their full path.
    let rest = rest
        .replace(&format!("sessions/{old}/"), &format!("sessions/{new}/"))
        .replace(
            &format!("sessions\\\\{old}\\\\"),
            &format!("sessions\\\\{new}\\\\"),
        );
    let mut moves = vec![(root.join(old), root.join(new))];
    for side in ["todos.json", "mcp-tasks.json"] {
        moves.push((
            root.join(format!("{old}.{side}")),
            root.join(format!("{new}.{side}")),
        ));
    }
    for (a, b) in moves {
        if a.exists() && !b.exists() {
            std::fs::rename(a, b).map_err(err)?;
        }
    }
    crate::turns::move_marks(config_dir, old, new)?;
    nyx_core::work_file::write_private_atomic(&to, format!("{head}\n{rest}").as_bytes())?;
    // History sorts by this time.
    let _ = std::fs::File::options()
        .write(true)
        .open(&to)
        .and_then(|file| file.set_modified(modified));
    std::fs::remove_file(&from).map_err(err)
}

/// The project of the chat used last among `rows`, by name. Pins don't count.
pub fn last_project(rows: Vec<ChatRow>) -> Option<String> {
    rows.into_iter()
        .filter(|row| row.project.is_some())
        .max_by_key(|row| row.updated)
        .and_then(|row| row.project)
}

/// Chats in Recently deleted: still on disk, but not to be read from.
pub(crate) fn trashed_ids(config_dir: &Path) -> std::collections::HashSet<String> {
    crate::chat_tabs::list_deleted(config_dir)
        .into_iter()
        .map(|tab| tab.id)
        .collect()
}

/// Every chat as saved, newest activity first, pins left out of the order
/// and chats in Recently deleted left out.
pub fn all_saved(config_dir: &Path) -> Vec<SessionInfo> {
    let _config = ConfigGuard::set(config_dir);
    let trashed = trashed_ids(config_dir);
    let mut found = shell_sessions();
    found.retain(|(row, _)| !trashed.contains(&row.id));
    found.sort_by(|(a, _), (b, _)| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
    found.into_iter().map(|(_, info)| info).collect()
}

/// Chats whose title or transcript holds `query`, ignoring case. A blank
/// query lists them all.
pub fn search(config_dir: &Path, query: &str) -> Vec<ChatRow> {
    let needle = query.trim().to_lowercase();
    let _config = ConfigGuard::set(config_dir);
    shell_sessions()
        .into_iter()
        .filter(|(row, info)| {
            needle.is_empty()
                || row.title.to_lowercase().contains(&needle)
                || nyx_agent::transcript_pairs(info)
                    .iter()
                    .any(|(_, text)| text.to_lowercase().contains(&needle))
        })
        .take(SEARCH_CAP)
        .map(|(row, _)| row)
        .collect()
}

/// The transcript's lines: user and assistant messages and the model's
/// thoughts as they were shown, and each run of tool steps folded into one
/// `Tools` line that names them and holds what each one did.
pub fn lines(info: &SessionInfo) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let assign_ids = info.id.starts_with(PREFIX);
    let mut msg_idx: usize = 0;
    let mut next_id = || {
        if assign_ids {
            let id = format!("m-{msg_idx}");
            msg_idx += 1;
            Some(id)
        } else {
            None
        }
    };
    let mut last_user_ask = String::new();
    for row in nyx_agent::shown_rows(info) {
        match row {
            ShownRow::Thought(thought) => out.push(Line {
                role: Role::Thought,
                text: thought.text,
                source: thought.source,
                ..Line::default()
            }),
            ShownRow::Call {
                call_id,
                name,
                arguments,
            } => {
                let step = ToolStep {
                    call_id,
                    name: name.clone(),
                    arguments: preview(&arguments, ARGUMENTS_CAP),
                    output: String::new(),
                    status: StepStatus::Unfinished,
                };
                match out.last_mut() {
                    Some(line) if line.role == Role::Tools => {
                        line.text.push_str(", ");
                        line.text.push_str(&name);
                        line.steps.push(step);
                    }
                    _ => out.push(Line {
                        role: Role::Tools,
                        text: name,
                        steps: vec![step],
                        ..Line::default()
                    }),
                }
            }
            ShownRow::Output {
                call_id,
                output,
                failed,
            } => {
                // The newest call with this id: some models number their
                // calls from one again each turn.
                let step = out
                    .iter_mut()
                    .rev()
                    .flat_map(|line| line.steps.iter_mut().rev())
                    .find(|step| step.call_id == call_id);
                if let Some(step) = step {
                    step.output = preview(&output, OUTPUT_CAP);
                    step.status = if failed {
                        StepStatus::Failed
                    } else {
                        StepStatus::Completed
                    };
                }
            }
            ShownRow::Message {
                role: "assistant",
                text,
            } => {
                // Discarded stubs and leaked steering never become History lines.
                if nyx_core::hide_from_transcript("assistant", &text) {
                    continue;
                }
                let creative = nyx_core::creative_moments::parse_message(&text).and_then(
                    |(caption, picture)| {
                        let media = nyx_agent::session_media_dir(&info.id).ok()?;
                        let path = Path::new(picture);
                        let name = path.file_name()?.to_str()?;
                        (path.parent() == Some(media.as_path())
                            && name.starts_with("creative-")
                            && name.ends_with(".png"))
                        .then(|| (caption.to_string(), picture.to_string()))
                    },
                );
                let writing = nyx_core::user_requested_writing(&last_user_ask);
                let keep = nyx_core::user_asked_to_repeat(&last_user_ask);
                let (text, picture) = match creative {
                    Some((caption, picture)) => (caption, Some(picture)),
                    None => (
                        nyx_core::collapse_exact_repeat_with(
                            &nyx_core::scrub_visible_assistant_text_for(
                                &nyx_core::objectives::without_markers(
                                    &nyx_core::split_chip_trailer(&text).0,
                                ),
                                writing,
                            ),
                            keep,
                        ),
                        None,
                    ),
                };
                if text.trim().is_empty() {
                    continue;
                }
                out.push(Line {
                    id: next_id(),
                    role: Role::Assistant,
                    // The reply's chips block was never shown.
                    text,
                    picture,
                    ..Line::default()
                });
            }
            ShownRow::Message { text, .. } => {
                if nyx_core::hide_from_transcript("user", &text) {
                    continue;
                }
                last_user_ask = text.clone();
                let (reply_to, clean) = nyx_core::chat_meta::parse_reply_context(&text);
                // The automatic Print Lab snapshot is for the model; the person
                // sees the message they sent.
                let hidden;
                let clean = if crate::turns::is_print_lab_chat(&info.id) {
                    hidden = crate::turns::without_print_lab(clean);
                    hidden.as_str()
                } else {
                    clean
                };
                if clean.trim().is_empty() {
                    continue;
                }
                out.push(Line {
                    id: next_id(),
                    role: Role::User,
                    text: clean.to_string(),
                    reply_to,
                    ..Line::default()
                });
            }
        }
    }
    out
}

/// A saved shell chat as its file holds it.
pub fn saved(config_dir: &Path, id: &str) -> Result<SessionInfo, String> {
    let id = shell_id(id)?;
    let _config = ConfigGuard::set(config_dir);
    nyx_agent::load_session(id)
}

/// The chat's newest `limit` lines (at least one), oldest first.
pub fn load(config_dir: &Path, id: &str, limit: usize) -> Result<Transcript, String> {
    let info = saved(config_dir, id)?;
    let mut reactions = nyx_agent::active_reactions(&info);
    let mut links = nyx_agent::reply_links(&info);
    let mut all = lines(&info);
    for line in &mut all {
        if line.role == Role::Assistant {
            line.unverified =
                nyx_agent::grounding::unverified_for(config_dir, &info.id, &line.text);
        }
        if let Some(ref msg_id) = line.id {
            if let Some(mut list) = reactions.remove(msg_id) {
                list.retain(|e| e.emoji != nyx_core::chat_meta::REPLY_SIGNAL);
                line.reactions = list;
            }
            if line.reply_to.is_none() {
                line.reply_to = links.remove(msg_id);
            }
        }
    }
    let earlier = all.len().saturating_sub(limit.max(1));
    let lines = all.split_off(earlier);
    Ok(Transcript {
        id: info.id,
        title: info.title,
        lines,
        earlier,
    })
}

/// Record stop / regenerate / copy feedback for an assistant reply.
/// `reply_text` supplies tone tags; never stored. Direction chips only apply
/// to regenerate.
pub fn record_feedback(
    config_dir: &Path,
    conversation_id: &str,
    message_id: &str,
    kind: &str,
    direction: Option<&str>,
    reply_text: Option<&str>,
) -> Result<bool, String> {
    let id = shell_id(conversation_id)?;
    let action = nyx_core::chat_signals::UiAction::parse(kind)
        .ok_or_else(|| format!("Unknown chat feedback kind: {kind}"))?;
    let dir = match action {
        nyx_core::chat_signals::UiAction::Regenerate => direction
            .map(|d| {
                nyx_core::chat_signals::RegenDirection::parse(d)
                    .ok_or_else(|| format!("Unknown regenerate direction: {d}"))
            })
            .transpose()?,
        _ => None,
    };
    let tags = reply_text
        .map(nyx_core::chat_meta::tone_features)
        .unwrap_or_default();
    let recorded = nyx_core::chat_signals::record_ui_action(
        config_dir,
        id,
        message_id,
        action,
        &tags,
        dir,
        nyx_core::now_ms(),
    );
    Ok(recorded)
}

/// Classify the person's new message as a style/content/agency correction,
/// re-ask, or accept cue, and record it once against the prior assistant
/// turn (or prior user turn for a re-ask). Learning-paused writes are skipped.
pub fn observe_user_message(config_dir: &Path, conversation_id: &str, text: &str) {
    let Ok(id) = shell_id(conversation_id) else {
        return;
    };
    let _config = ConfigGuard::set(config_dir);
    let Ok(info) = nyx_agent::load_session(id) else {
        // Brand-new chat: nothing prior to signal against.
        return;
    };
    let shown = lines(&info);
    let prev_ms = updated_ms(id, info.created);
    let prev_user = shown
        .iter()
        .rev()
        .find(|l| l.role == Role::User)
        .map(|l| (l.text.as_str(), prev_ms));
    let target = shown
        .iter()
        .rev()
        .find(|l| l.role == Role::Assistant)
        .and_then(|l| l.id.clone())
        .or_else(|| {
            shown
                .iter()
                .rev()
                .find(|l| l.role == Role::User)
                .and_then(|l| l.id.clone())
        });
    let Some(turn_id) = target else {
        return;
    };
    let now = nyx_core::now_ms();
    let cue = nyx_core::chat_signals::classify_user_message(
        text,
        prev_user.map(|(t, _)| t),
        prev_user.map(|(_, ms)| ms),
        now,
    );
    if let Some(cue) = cue {
        let _ = nyx_core::chat_signals::record_cue(config_dir, id, &turn_id, cue, now);
    }
}

/// Toggle an emoji reaction on `message_id` inside a saved shell chat.
/// Adds or updates the reaction entry, or removes it when toggled again;
/// assistant messages carry producing `model` and `route` when known, and the
/// learner's task type and arm when it saw the turn. Every entry carries the
/// emoji's rating, and the message's vote nudges the router's score for that
/// arm. A reaction on an answer also teaches tone from the answer's shape
/// tags. Nothing here leaves the machine.
pub fn toggle_reaction(
    config_dir: &Path,
    id: &str,
    message_id: &str,
    emoji: &str,
) -> Result<Vec<nyx_core::chat_meta::ReactionEntry>, String> {
    let id = shell_id(id)?;
    if emoji == nyx_core::chat_meta::REPLY_SIGNAL {
        return Err(NOT_A_REACTION.into());
    }
    let _config = ConfigGuard::set(config_dir);
    let info = nyx_agent::load_session(id)?;
    let already = nyx_agent::active_reactions(&info)
        .get(message_id)
        .is_some_and(|list| list.iter().any(|entry| entry.emoji == emoji));
    let rating = nyx_core::chat_meta::sentiment_of(emoji).1;
    let answer = answer_text(&info, message_id);
    let entry = signal_entry(&info, message_id, emoji, rating, answer.is_some());
    let tags = answer.as_deref().map(nyx_core::chat_meta::tone_features);
    let tone = nyx_agent::route::reactions::tone_signals(&info, &entry, already, tags.as_deref());
    let updated = nyx_agent::route::reactions::record(config_dir, &info, entry, already)?;
    nyx_core::learn::hub::note_all(tone);
    let mut list = nyx_agent::active_reactions(&updated)
        .remove(message_id)
        .unwrap_or_default();
    list.retain(|e| e.emoji != nyx_core::chat_meta::REPLY_SIGNAL);
    Ok(list)
}

const NOT_A_REACTION: &str = "That isn't a reaction.";

/// A quoted reply to an answer: its words' praise or correction is that
/// answer's vote at half an emoji's weight, and teaches tone the same way.
/// Other replies, and a chat with no file yet, record nothing. Nothing here
/// leaves the machine.
pub fn note_quoted_reply(
    config_dir: &Path,
    id: &str,
    reply: &nyx_core::chat_meta::ReplyRef,
    words: &str,
) {
    if reply.role != "assistant" {
        return;
    }
    let Some((_, rating)) = nyx_core::chat_meta::reply_sentiment(words) else {
        return;
    };
    let Ok(id) = shell_id(id) else {
        return;
    };
    let _config = ConfigGuard::set(config_dir);
    let Ok(info) = nyx_agent::load_session(id) else {
        return;
    };
    let answer = answer_text(&info, &reply.id);
    let entry = signal_entry(
        &info,
        &reply.id,
        nyx_core::chat_meta::REPLY_SIGNAL,
        rating,
        answer.is_some(),
    );
    let tags = answer.as_deref().map(nyx_core::chat_meta::tone_features);
    let tone = nyx_agent::route::reactions::tone_signals(&info, &entry, false, tags.as_deref());
    if nyx_agent::route::reactions::record(config_dir, &info, entry, false).is_ok() {
        nyx_core::learn::hub::note_all(tone);
    }
}

/// `message_id`'s text when it is an answer in chat `info`.
fn answer_text(info: &nyx_agent::SessionInfo, message_id: &str) -> Option<String> {
    lines(info)
        .into_iter()
        .find(|l| l.id.as_deref() == Some(message_id) && l.role == Role::Assistant)
        .map(|l| l.text)
}

/// A signal on `message_id` now: the producing model, route, task type and
/// arm when its turn saved them, else the chat's model for an answer.
fn signal_entry(
    info: &nyx_agent::SessionInfo,
    message_id: &str,
    emoji: &str,
    rating: i8,
    is_answer: bool,
) -> nyx_core::chat_meta::ReactionEntry {
    let origin = nyx_agent::turn_routes(info).remove(message_id);
    let model = match &origin {
        Some(o) => Some(o.model.clone()),
        None => (is_answer && !info.model.is_empty()).then(|| info.model.clone()),
    };
    nyx_core::chat_meta::ReactionEntry {
        message_id: message_id.to_string(),
        emoji: emoji.to_string(),
        ts_ms: nyx_core::now_ms(),
        model,
        route: origin.as_ref().map(|o| o.route.clone()),
        rating: Some(rating),
        kind: origin.as_ref().and_then(|o| o.kind.clone()),
        arm: origin.and_then(|o| o.arm),
        burst: None,
    }
}

/// Renames a saved chat. A chat with no file yet can't be renamed.
pub fn rename(config_dir: &Path, id: &str, title: &str) -> Result<(), String> {
    let id = shell_id(id)?;
    crate::chat_tabs::refuse_main(config_dir, id)?;
    if title.trim().is_empty() {
        return Err(NO_NAME.into());
    }
    let _config = ConfigGuard::set(config_dir);
    nyx_agent::load_session(id)?;
    nyx_agent::rename_session(id, title)
}

/// Deletes the chat's file and its files; a turn still running is not
/// written back. Any sessions forked from it go with it.
pub fn delete(config_dir: &Path, id: &str) -> Result<(), String> {
    let id = shell_id(id)?;
    crate::chat_tabs::refuse_main(config_dir, id)?;
    match delete_chats(config_dir, &[id.to_string()]).failed {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// What deleting a list of chats did: the ones that went, and why it stopped
/// before the end of the list when a chat could not be deleted.
#[derive(Debug, PartialEq, Eq)]
struct Deleted {
    gone: Vec<String>,
    failed: Option<String>,
}

/// Deletes these shell chats and answers with the ones that went: each
/// chat's file and its files, then their forks in one pass over the saved
/// sessions, then the pins in one write. A chat that can't be deleted stops
/// it; the ones before it are gone and cleaned up after, and are still
/// named in the answer.
fn delete_chats(config_dir: &Path, ids: &[String]) -> Deleted {
    let _config = ConfigGuard::set(config_dir);
    let mut gone: Vec<String> = Vec::with_capacity(ids.len());
    let mut failed = None;
    for id in ids {
        let deleted = shell_id(id).and_then(|id| {
            nyx_agent::delete_session(id)?;
            Ok(id.to_string())
        });
        match deleted {
            Ok(id) => gone.push(id),
            Err(why) => {
                failed = Some(why);
                break;
            }
        }
    }
    nyx_agent::delete_forks_of(&gone);
    GONE_PULSE_CHATS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(
            gone.iter()
                .filter(|id| id.starts_with(PULSE_PREFIX))
                .cloned(),
        );
    for id in &gone {
        crate::chat_zoom::forget(config_dir, id);
    }
    crate::bg_runs::durable::forget_chats(config_dir, &gone);
    #[cfg(desktop)]
    crate::proactive::conversations::chats_deleted(config_dir, &gone);
    #[cfg(desktop)]
    crate::creative_moments::chats_deleted(config_dir, &gone);
    crate::claude_chat::forget_chats(config_dir, &gone);
    crate::turns::forget_marks(config_dir, &gone);
    let _pin_guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pins = pinned_ids(config_dir);
    let before = pins.len();
    let kept: Vec<String> = pins.into_iter().filter(|p| !gone.contains(p)).collect();
    if kept.len() != before {
        let _ = write_pins_atomic(config_dir, &kept);
    }
    Deleted { gone, failed }
}

/// Takes one message out of a saved shell chat, so the model never reads it
/// again: the ask `text` (`later` counts the same ask sent after it), or with
/// `reply` the reply to that ask (no `text`: the reply before any ask).
/// False when the saved chat had no copy of it. A running reply refuses.
pub fn forget(
    config_dir: &Path,
    id: &str,
    reply: bool,
    text: Option<&str>,
    later: usize,
) -> Result<bool, String> {
    let id = shell_id(id)?;
    let _config = ConfigGuard::set(config_dir);
    let what = match (reply, text) {
        (true, ask) => nyx_agent::Forget::Reply {
            ask: ask.map(|text| (text, later)),
        },
        (false, Some(text)) => nyx_agent::Forget::Ask { text, later },
        (false, None) => return Err(NO_MESSAGE.into()),
    };
    let gone = nyx_agent::forget_message(id, what)? == nyx_agent::Forgotten::Removed;
    if gone {
        nyx_agent::free_response_cache::forget_chat(config_dir, id);
    }
    Ok(gone)
}

/// Delete message… with no message named.
pub const NO_MESSAGE: &str = "Pick the message to delete.";

/// The sidebar's folders and projects from `{config}/projects.json`, in file
/// order; the page builds the tree from `parent`.
pub fn project_nodes(config_dir: &Path) -> Result<Vec<ProjectNode>, String> {
    crate::projects::load(config_dir)
}

/// Delete all asks twice: the first click arms it, and a second click inside
/// [`DELETE_ALL_ARM`] deletes, but never sooner than [`DELETE_ALL_MIN`] after
/// the first (the second half of a double-click), as the cabin's does.
pub const DELETE_ALL_ARM: Duration = Duration::from_secs(5);
pub const DELETE_ALL_MIN: Duration = Duration::from_millis(500);

/// Where Delete all stands after a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Arm {
    /// Armed (or still armed after a too-quick second click): ask again.
    Armed,
    /// Every chat was deleted.
    Deleted,
}

/// The armed state, shared by the Delete all button: when the first click
/// came, and the chats it counted. Those are the chats a yes deletes.
#[derive(Debug, Default)]
pub struct DeleteArm {
    at: Option<Instant>,
    ids: Vec<String>,
}

/// What a Delete all click does.
#[derive(Debug, PartialEq, Eq)]
enum Click {
    /// The first click, or one after the window lapsed: it arms.
    Arm,
    /// The second half of a double-click: still armed, nothing else.
    Keep,
    /// The armed second click: delete.
    Delete,
}

impl DeleteArm {
    pub const fn new() -> Self {
        Self {
            at: None,
            ids: Vec::new(),
        }
    }

    fn click(&mut self, now: Instant) -> Click {
        match self.at {
            Some(at) if now.saturating_duration_since(at) < DELETE_ALL_MIN => Click::Keep,
            Some(at) if now.saturating_duration_since(at) <= DELETE_ALL_ARM => {
                self.at = None;
                Click::Delete
            }
            _ => {
                self.at = Some(now);
                Click::Arm
            }
        }
    }

    pub fn cancel(&mut self) {
        self.at = None;
        self.ids.clear();
    }
}

/// Delete all's answer: where it stands, and how many chats a yes removes
/// (or removed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeleteAll {
    pub state: Arm,
    pub count: usize,
    /// The chats that were deleted; empty until `state` is `Deleted`.
    pub ids: Vec<String>,
    /// Why deleting stopped before the last chat named, when it did. The
    /// chats in `ids` are gone all the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One Delete all click. Nothing is deleted unless the click is the armed
/// second one; then the shell chats the first click counted go, with their
/// forks and pins. A chat started after the first click was never named, so
/// it stays. Grok CLI and cabin chats are not this app's to delete.
pub fn delete_all(
    config_dir: &Path,
    arm: &Mutex<DeleteArm>,
    now: Instant,
) -> Result<DeleteAll, String> {
    delete_all_with(config_dir, arm, now, delete_chats)
}

/// [`delete_all`] with the deleting step named, so a test can look at the
/// arm while it runs.
fn delete_all_with(
    config_dir: &Path,
    arm: &Mutex<DeleteArm>,
    now: Instant,
    delete: impl FnOnce(&Path, &[String]) -> Deleted,
) -> Result<DeleteAll, String> {
    // Only the click is decided under the lock: the listing before it and
    // the deleting after it read and write the disk, and Cancel (a
    // main-thread command) takes the same lock.
    // Main always stays, so Delete all never names it.
    let main = crate::chat_tabs::main_id(config_dir);
    let listed: Vec<String> = list(config_dir)
        .into_iter()
        .map(|r| r.id)
        .filter(|id| Some(id) != main.as_ref())
        .collect();
    let named = {
        let mut arm = arm.lock().unwrap_or_else(|e| e.into_inner());
        match arm.click(now) {
            Click::Delete => std::mem::take(&mut arm.ids),
            click => {
                if click == Click::Arm {
                    arm.ids = listed;
                }
                return Ok(DeleteAll {
                    state: Arm::Armed,
                    count: arm.ids.len(),
                    ids: Vec::new(),
                    error: None,
                });
            }
        }
    };
    let Deleted { gone, failed } = delete(config_dir, &named);
    match failed {
        // Nothing went: the error is the whole answer.
        Some(why) if gone.is_empty() => Err(why),
        // The chats that went are named even when a later one stopped it,
        // so the caller ends their workers and the page closes them.
        error => Ok(DeleteAll {
            state: Arm::Deleted,
            count: gone.len(),
            ids: gone,
            error,
        }),
    }
}

/// A chat this app lists but never writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyRow {
    pub id: String,
    pub title: String,
    /// Unix ms of the file's last change; 0 when it can't be read.
    pub updated: u64,
    /// "cli" for a Grok CLI session, "cabin" for a chat from the egui cabin.
    pub source: &'static str,
}

fn modified_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |at| at.as_millis() as u64)
}

/// Where a read-only row's text comes from.
enum Source {
    /// A Grok CLI session file, when the session has one.
    Cli(Option<PathBuf>),
    /// A cabin chat, as the listing read it. The listing never repairs a
    /// file, so a view of it never writes one.
    Cabin(Box<SessionInfo>),
}

/// Grok CLI sessions (`cli_home`) and the cabin's own chats, read-only.
///
/// Cabin chats list read-only while both apps ship: a session file has one
/// writer, so the shell never resumes, renames or deletes them. Once the cabin
/// is retired this is where they become the shell's own. Forked sessions and
/// the shell's own chats stay off this list.
pub fn read_only(config_dir: &Path, cli_home: Option<&Path>, query: &str) -> Vec<ReadOnlyRow> {
    read_only_sources(config_dir, cli_home, query)
        .into_iter()
        .map(|(row, _)| row)
        .collect()
}

fn read_only_sources(
    config_dir: &Path,
    cli_home: Option<&Path>,
    query: &str,
) -> Vec<(ReadOnlyRow, Source)> {
    let needle = query.trim().to_lowercase();
    let _config = ConfigGuard::set(config_dir);
    let cli = match cli_home {
        Some(home) => nyx_core::cli_history::discover_session_files_in(home),
        None => nyx_core::cli_history::discover_session_files(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<(ReadOnlyRow, Source)> = Vec::new();
    for session in cli {
        if !seen.insert(session.id.clone()) {
            continue;
        }
        rows.push((
            ReadOnlyRow {
                updated: session.path.as_deref().map_or(0, modified_ms),
                id: session.id,
                title: session.title,
                source: "cli",
            },
            Source::Cli(session.path),
        ));
    }
    for info in nyx_agent::list_sessions() {
        if info.id.starts_with(PREFIX)
            || !info.forked_from.is_empty()
            || !seen.insert(info.id.clone())
        {
            continue;
        }
        rows.push((
            ReadOnlyRow {
                updated: updated_ms(&info.id, info.created),
                id: info.id.clone(),
                title: info.title.clone(),
                source: "cabin",
            },
            Source::Cabin(Box::new(info)),
        ));
    }
    rows.retain(|(r, _)| needle.is_empty() || r.title.to_lowercase().contains(&needle));
    rows.sort_by(|(a, _), (b, _)| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
    rows.truncate(SEARCH_CAP);
    rows
}

/// The text of a CLI `chat_history.jsonl` record's content: strings and
/// `text` fields, in order.
fn json_texts(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(items) => items.iter().for_each(|i| json_texts(i, out)),
        serde_json::Value::Object(map) => {
            if let Some(t) = map.get("text") {
                json_texts(t, out);
            }
        }
        _ => {}
    }
}

/// How much of a CLI session file a view reads: its newest part.
const CLI_VIEW_BYTES: u64 = 2 * 1024 * 1024;

pub const CLI_UNREADABLE: &str = "That session's file couldn't be read.";

/// The newest [`CLI_VIEW_BYTES`] of a CLI session file under `home`, from
/// the first whole line. A link is never followed, and nothing outside the
/// CLI folder is opened: the CLI's sign-in and settings files sit beside its
/// sessions, and this app never reads them.
fn cli_text(home: &Path, path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    if std::fs::symlink_metadata(path)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let real = std::fs::canonicalize(path).ok()?;
    let inside = ["memory", "sessions", "worktrees"].iter().any(|root| {
        std::fs::canonicalize(home.join(root)).is_ok_and(|root| real.starts_with(root))
    });
    if !inside {
        return None;
    }
    let mut file = std::fs::File::open(&real).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(CLI_VIEW_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut raw = Vec::new();
    file.take(CLI_VIEW_BYTES).read_to_end(&mut raw).ok()?;
    if start > 0 {
        // The cut fell inside a line (and maybe inside a character).
        let line = raw
            .iter()
            .position(|b| *b == b'\n')
            .map_or(raw.len(), |at| at + 1);
        raw.drain(..line);
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

fn cli_lines(home: &Path, path: &Path) -> Result<Vec<Line>, String> {
    let raw = cli_text(home, path).ok_or_else(|| CLI_UNREADABLE.to_string())?;
    if path.extension().and_then(|e| e.to_str()) == Some("md") {
        return Ok(nyx_core::cli_history::parse_session_markdown(&raw)
            .into_iter()
            .map(|(role, text)| Line {
                role: if role.eq_ignore_ascii_case("user") {
                    Role::User
                } else {
                    Role::Assistant
                },
                text,
                ..Line::default()
            })
            .collect());
    }
    let mut out = Vec::new();
    for rec in raw
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
    {
        let role = match rec.get("type").and_then(|t| t.as_str()) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        let mut texts = Vec::new();
        if let Some(c) = rec.get("content") {
            json_texts(c, &mut texts);
        }
        let text = texts.join("\n").trim().to_string();
        if !text.is_empty() {
            out.push(Line {
                role,
                text,
                ..Line::default()
            });
        }
    }
    Ok(out)
}

/// A read-only chat's newest `limit` lines, for the page to show in place.
/// Only ids `read_only` lists open; never a shell chat, so the view can't
/// become a second writer.
pub fn view_read_only(
    config_dir: &Path,
    cli_home: Option<&Path>,
    id: &str,
    limit: usize,
) -> Result<Transcript, String> {
    let id = id.trim();
    if id.starts_with(PREFIX) {
        return Err(NOT_READ_ONLY.into());
    }
    let (row, source) = read_only_sources(config_dir, cli_home, "")
        .into_iter()
        .find(|(r, _)| r.id == id)
        .ok_or_else(|| NOT_READ_ONLY.to_string())?;
    let mut all = match source {
        Source::Cabin(info) => lines(&info),
        Source::Cli(path) => {
            let path = path.ok_or_else(|| NOT_READ_ONLY.to_string())?;
            let home = cli_home
                .map(Path::to_path_buf)
                .or_else(nyx_core::cli_history::grok_home)
                .ok_or_else(|| NOT_READ_ONLY.to_string())?;
            cli_lines(&home, &path)?
        }
    };
    let earlier = all.len().saturating_sub(limit.max(1));
    let lines = all.split_off(earlier);
    Ok(Transcript {
        id: row.id,
        title: row.title,
        lines,
        earlier,
    })
}

pub const NOT_READ_ONLY: &str = "That isn't a chat this page can show.";

/// A tool step a search matched: the chat, the turn, and the row's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRow {
    pub chat: String,
    pub turn: u32,
    pub line: String,
}

/// Tool steps (from `spans/*.jsonl`) whose chat title, tool, decision or
/// claim hold every word of `query`, over the shell's own chats only. Reads
/// span files, so call it off the main thread.
pub fn step_search(config_dir: &Path, query: &str) -> Vec<StepRow> {
    let titles: std::collections::HashMap<String, String> = {
        let _config = ConfigGuard::set(config_dir);
        shell_sessions()
            .into_iter()
            .map(|(row, _)| (row.id, row.title))
            .collect()
    };
    nyx_agent::harness::search_spans(config_dir, query, &titles, &[])
        .hits
        .into_iter()
        .map(|h| StepRow {
            chat: h.chat_id,
            turn: h.turn,
            line: h.line,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Route, Session, SessionMode};
    use nyx_agent::{
        AuthKind, CancelToken, ClientError, ContentPart, DesktopOps, FunctionCall, InputItem,
        ModelClient, PermMode, ResponsesRequest, StreamEvent, ToolOutput, TurnOutput,
    };
    use nyx_core::test_support::files_root::pin_home;
    use nyx_core::wire::Thought;
    use nyx_core::ProjectKind;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-history-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    struct NoDesktop;

    impl DesktopOps for NoDesktop {
        fn halted(&self) -> bool {
            false
        }
        fn locked(&self) -> bool {
            false
        }
        fn call(&self, _name: &str, _args: &serde_json::Value) -> ToolOutput {
            ToolOutput::err("no desktop in tests")
        }
    }

    fn no_desktop() -> Box<dyn DesktopOps> {
        Box::new(NoDesktop)
    }

    /// Replies with `reply`, after one `read_file` call when `tool` is set,
    /// and keeps every request it got.
    struct Model {
        reply: &'static str,
        tool: bool,
        /// Thinking streamed before the reply's text.
        thought: Option<&'static str>,
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl Model {
        fn new(reply: &'static str, tool: bool) -> Arc<Self> {
            Arc::new(Self {
                reply,
                tool,
                thought: None,
                requests: Mutex::new(Vec::new()),
            })
        }

        fn thinking(reply: &'static str, thought: &'static str) -> Arc<Self> {
            Arc::new(Self {
                reply,
                tool: true,
                thought: Some(thought),
                requests: Mutex::new(Vec::new()),
            })
        }

        /// The (role, text) of every message in the request at `index`.
        fn messages(&self, index: usize) -> Vec<(String, String)> {
            let requests = self.requests.lock().expect("requests");
            requests[index]
                .input
                .iter()
                .filter_map(|item| match item {
                    InputItem::Message { role, content } if role != "system" => Some((
                        role.clone(),
                        content
                            .iter()
                            .filter_map(|part| match part {
                                ContentPart::InputText(text) => Some(text.as_str()),
                                ContentPart::InputImage(_) => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )),
                    _ => None,
                })
                .collect()
        }
    }

    impl ModelClient for Model {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut requests = self.requests.lock().expect("requests");
            requests.push(req.clone());
            let asked_tool = req
                .input
                .iter()
                .any(|item| matches!(item, InputItem::FunctionCallOutput { .. }));
            if self.tool && !asked_tool {
                return Ok(TurnOutput {
                    calls: vec![FunctionCall {
                        call_id: "call-1".into(),
                        name: "read_file".into(),
                        arguments: r#"{"target_file":"a.txt"}"#.into(),
                    }],
                    ..TurnOutput::default()
                });
            }
            if let Some(thought) = self.thought {
                sink(StreamEvent::ReasoningDelta(thought.into()));
            }
            sink(StreamEvent::TextDelta(self.reply.into()));
            Ok(TurnOutput {
                text: self.reply.into(),
                ..TurnOutput::default()
            })
        }
    }

    /// One message through a fresh worker for `id`, as the shell runs it.
    fn turn(id: &str, config: &Path, workspace: &Path, model: Arc<Model>, text: &str) {
        let session = Session::spawn_with(id, config.to_path_buf(), no_desktop);
        let route = Route {
            client: model,
            auth_kind: AuthKind::ApiKey,
            workspace: workspace.to_path_buf(),
            mode: PermMode::Auto,
            desktop: false,
            session: SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions: true,
            lead: false,
        };
        assert_eq!(
            session.prompt(text, Vec::new(), route, Box::new(|_| {})),
            Ok("end_turn".to_string())
        );
    }

    fn line(role: Role, text: &str) -> Line {
        Line {
            role,
            text: text.into(),
            ..Line::default()
        }
    }

    /// The `Tools` line for [`Model`]'s one `read_file` call on `a.txt`.
    fn read_step(shown: &Transcript, says: &str) -> Line {
        let output = &shown.lines[1].steps[0].output;
        assert!(output.contains(says), "{output}");
        Line {
            steps: vec![ToolStep {
                call_id: "call-1".into(),
                name: "read_file".into(),
                arguments: r#"{"target_file":"a.txt"}"#.into(),
                output: output.clone(),
                status: StepStatus::Completed,
            }],
            ..line(Role::Tools, "read_file")
        }
    }

    fn msg(id: &str, role: Role, text: &str) -> Line {
        Line {
            id: Some(id.into()),
            role,
            text: text.into(),
            ..Line::default()
        }
    }

    #[test]
    fn a_reopened_chat_shows_its_thought_above_the_reply_and_exports_leave_it_out() {
        let (config, workspace) = (temp_dir("thought-cfg"), temp_dir("thought-ws"));
        std::fs::write(workspace.join("a.txt"), "a typo here").expect("a.txt");
        let id = "shell-history-thought";
        let model = Model::thinking("It says: a typo here.", "The text is on line 1.");
        turn(
            id,
            &config,
            &workspace,
            Arc::clone(&model),
            "what does a.txt say?",
        );
        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(
            shown.lines,
            vec![
                msg("m-0", Role::User, "what does a.txt say?"),
                read_step(&shown, "a typo here"),
                line(Role::Thought, "The text is on line 1."),
                msg("m-1", Role::Assistant, "It says: a typo here."),
            ]
        );
        let tail = load(&config, id, 2).expect("Show earlier counts the thought");
        assert_eq!(tail.earlier, 2);
        let md = crate::export::markdown(&shown);
        assert!(md.contains("It says: a typo here."), "{md}");
        assert!(!md.contains("line 1"), "{md}");
        let saved = saved(&config, id).expect("saved");
        let sent: Vec<String> = saved
            .input()
            .into_iter()
            .filter_map(|item| match item {
                InputItem::Message { content, .. } => content.into_iter().find_map(|p| match p {
                    ContentPart::InputText(t) => Some(t),
                    ContentPart::InputImage(_) => None,
                }),
                _ => None,
            })
            .collect();
        assert!(
            sent.iter().all(|t| !t.contains("line 1")),
            "the thought never goes back to the model: {sent:?}"
        );
    }

    /// Thinks in a summary, says that more was hidden, then answers.
    struct Summarizes;

    impl ModelClient for Summarizes {
        fn stream(
            &self,
            _: &ResponsesRequest,
            _: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            sink(StreamEvent::ReasoningDelta(Thought::summary("Rain is ")));
            sink(StreamEvent::ReasoningDelta(Thought::summary("likely <")));
            sink(StreamEvent::ReasoningDelta(Thought::redacted()));
            sink(StreamEvent::TextDelta("Take a coat.".into()));
            Ok(TurnOutput {
                text: "Take a coat.".into(),
                ..TurnOutput::default()
            })
        }
    }

    #[test]
    fn a_summary_and_hidden_thinking_are_marked_live_and_when_the_chat_reopens() {
        let (config, workspace) = (temp_dir("source-cfg"), temp_dir("source-ws"));
        let id = "shell-history-thought-source";
        let session = Session::spawn_with(id, config.clone(), no_desktop);
        let route = Route {
            client: Arc::new(Summarizes),
            auth_kind: AuthKind::ApiKey,
            workspace,
            mode: PermMode::Auto,
            desktop: false,
            session: SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions: true,
            lead: false,
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let page = Arc::clone(&seen);
        let ran = session.prompt(
            "do I need a coat?",
            Vec::new(),
            route,
            Box::new(move |event| {
                let event = serde_json::to_value(event).expect("json");
                if event["kind"] == "thought" {
                    page.lock().expect("page").push(event);
                }
            }),
        );
        assert_eq!(ran, Ok("end_turn".to_string()));
        assert_eq!(
            *seen.lock().expect("page"),
            [
                serde_json::json!({"kind": "thought", "text": "Rain is ", "source": "summary"}),
                serde_json::json!({"kind": "thought", "text": "likely ", "source": "summary"}),
                serde_json::json!({"kind": "thought", "text": "<", "source": "summary"}),
                serde_json::json!({"kind": "thought", "text": "", "source": "redacted"}),
            ]
        );
        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(
            serde_json::to_value(&shown.lines[1..3]).expect("json"),
            serde_json::json!([
                {"role": "thought", "text": "Rain is likely <", "source": "summary"},
                {"role": "thought", "text": "", "source": "redacted"},
            ])
        );
    }

    #[test]
    fn a_chat_lists_loads_and_resumes_with_its_first_turn() {
        let (config, workspace) = (temp_dir("resume-cfg"), temp_dir("resume-ws"));
        let id = "shell-history-resume";
        // Greeting-only first asks become "Chat" (#3645); use a topic ask so the
        // derived title stays meaningful while resume still replays turn one.
        let first = Model::new("Hello back.", false);
        turn(id, &config, &workspace, Arc::clone(&first), "fix the dock crash");

        let rows = list(&config);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            (rows[0].id.as_str(), rows[0].title.as_str()),
            (id, "fix the dock crash")
        );
        assert!(rows[0].updated >= rows[0].created, "{rows:?}");

        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(
            shown,
            Transcript {
                id: id.into(),
                title: "fix the dock crash".into(),
                lines: vec![
                    msg("m-0", Role::User, "fix the dock crash"),
                    msg("m-1", Role::Assistant, "Hello back.")
                ],
                earlier: 0,
            }
        );

        // The worker for that chat is gone (New chat, a restart); a new one
        // with the same id sends the first turn along with the next message.
        let second = Model::new("Still here.", false);
        turn(
            id,
            &config,
            &workspace,
            Arc::clone(&second),
            "try the other monitor",
        );
        let sent = second.messages(0);
        let texts: Vec<&str> = sent.iter().map(|(_, text)| text.as_str()).collect();
        let at = |needle: &str| texts.iter().position(|text| text.ends_with(needle));
        let (hello, back, again) = (
            at("fix the dock crash").expect("first question resent"),
            at("Hello back.").expect("first reply resent"),
            at("try the other monitor").expect("new question"),
        );
        assert!(hello < back && back < again, "{sent:?}");
        assert_eq!(sent[back].0, "assistant");

        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(
            shown.lines,
            vec![
                msg("m-0", Role::User, "fix the dock crash"),
                msg("m-1", Role::Assistant, "Hello back."),
                msg("m-2", Role::User, "try the other monitor"),
                msg("m-3", Role::Assistant, "Still here."),
            ]
        );
        // Only the newest lines come back past the limit.
        let tail = load(&config, id, 2).expect("tail");
        assert_eq!(
            (tail.earlier, tail.lines),
            (
                2,
                vec![
                    msg("m-2", Role::User, "try the other monitor"),
                    msg("m-3", Role::Assistant, "Still here.")
                ]
            )
        );
        assert_eq!(list(&config).len(), 1);
    }

    #[test]
    fn a_replys_chips_block_becomes_follow_ups_and_never_shows() {
        let (config, workspace) = (temp_dir("chips-cfg"), temp_dir("chips-ws"));
        let id = "shell-history-chips";
        let model = Model::new(
            "Plug it in, then pick it in Settings.\n<chips>\nask|Explain the second step in more detail|Explain step two\nopen|automations|See automations\n</chips>",
            false,
        );
        let session = Session::spawn_with(id, config.clone(), no_desktop);
        let route = Route {
            client: Arc::clone(&model) as Arc<dyn ModelClient + Send + Sync>,
            auth_kind: AuthKind::ApiKey,
            workspace: workspace.clone(),
            mode: PermMode::Auto,
            desktop: false,
            session: SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions: true,
            lead: false,
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        assert_eq!(
            session.prompt(
                "how do I set up the backup drive?",
                Vec::new(),
                route,
                Box::new(move |event| sink.lock().expect("events").push(event)),
            ),
            Ok("end_turn".to_string())
        );
        // The chips rule rode on the cached rules.
        let asked = model.requests.lock().expect("requests")[0].clone();
        assert!(
            asked.input.iter().any(|item| matches!(
                item,
                InputItem::Message { role, content } if role == "system"
                    && content.iter().any(|part| matches!(
                        part,
                        ContentPart::InputText(text) if text.contains(nyx_core::CHIP_TRAILER_RULE)
                    ))
            )),
            "no chips rule in the system prompt"
        );
        let events = events.lock().expect("events").clone();
        let shown: String = events
            .iter()
            .filter_map(|event| match event {
                crate::agent::UiEvent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, "Plug it in, then pick it in Settings.\n");
        let ups = events
            .iter()
            .find_map(|event| match event {
                crate::agent::UiEvent::Suggestions { items } => Some(items.clone()),
                _ => None,
            })
            .expect("follow-ups");
        assert_eq!(
            ups.iter()
                .map(|c| (c.label.as_str(), c.view, c.mode.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("Explain step two", None, "chat"),
                ("See automations", Some("automations"), ""),
            ]
        );
        // The saved chat shows the reply as it was shown, and its follow-ups
        // stay with it until the chat moves on.
        let lines = load(&config, id, LOAD_CAP).expect("load").lines;
        assert_eq!(
            lines.last(),
            Some(&msg(
                "m-1",
                Role::Assistant,
                "Plug it in, then pick it in Settings.\n"
            ))
        );
        let saved = crate::chips::follow_ups(&config, id, 1).expect("saved");
        assert_eq!((saved.chips.len(), saved.mode.as_str()), (2, "chat"));
        assert_eq!(crate::chips::follow_ups(&config, id, 2), None);
    }

    /// A model whose every reply is cut at the output limit, or fails.
    struct Broken {
        cut: bool,
    }

    impl ModelClient for Broken {
        fn stream(
            &self,
            _req: &ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            if !self.cut {
                return Err(ClientError::Auth {
                    status: 401,
                    message: "bad key".into(),
                });
            }
            Ok(TurnOutput {
                text: "Step one, then".into(),
                truncated: true,
                truncate_reason: Some("max_output_tokens".into()),
                ..TurnOutput::default()
            })
        }
    }

    #[test]
    fn a_turn_that_was_cut_off_or_failed_is_saved_for_the_chats_row() {
        use crate::chips::LastTurn;
        let ended = |id: &str, client: Arc<dyn ModelClient + Send + Sync>| {
            let (config, workspace) = (temp_dir("last-cfg"), temp_dir("last-ws"));
            let route = Route {
                client,
                auth_kind: AuthKind::ApiKey,
                workspace,
                mode: PermMode::Auto,
                desktop: false,
                session: SessionMode::Chat,
                voice: String::new(),
                voice_session: None,
                suggestions: true,
                lead: false,
            };
            let session = Session::spawn_with(id, config.clone(), no_desktop);
            let _ = session.prompt(
                "write the backup drive setup guide",
                Vec::new(),
                route,
                Box::new(|_| {}),
            );
            crate::chips::follow_ups(&config, id, 1)
                .map(|ups| ups.last)
                .unwrap_or_default()
        };
        assert_eq!(
            ended("shell-last-cut", Arc::new(Broken { cut: true })),
            LastTurn {
                truncated: true,
                ..LastTurn::default()
            }
        );
        assert_eq!(
            ended("shell-last-failed", Arc::new(Broken { cut: false })),
            LastTurn {
                failed: true,
                ..LastTurn::default()
            }
        );
        assert_eq!(
            ended("shell-last-fine", Model::new("Plug it in.", false)),
            LastTurn::default()
        );
    }

    #[test]
    fn the_last_project_is_the_newest_chats_and_a_pin_does_not_count() {
        let chat = |updated, project: Option<&str>, pinned| ChatRow {
            id: format!("shell-{updated}"),
            title: String::new(),
            created: 0,
            updated,
            pinned,
            project: project.map(str::to_string),
            main: false,
        };
        let rows = vec![
            chat(1, Some("old-app"), true),
            chat(3, None, false),
            chat(2, Some("my-app"), false),
        ];
        assert_eq!(last_project(rows).as_deref(), Some("my-app"));
        assert_eq!(last_project(Vec::new()), None);
    }

    #[test]
    fn a_saved_chat_exports_as_markdown_and_never_over_an_older_file() {
        let (config, workspace) = (temp_dir("export-cfg"), temp_dir("export-ws"));
        let out = temp_dir("export-out");
        let id = "shell-history-export";
        // A file ask keeps its tools. A casual line like "pick a colour"
        // answers as chat and never runs read_file.
        turn(
            id,
            &config,
            &workspace,
            Model::new("Blue suits it.", true),
            "read the colour file",
        );
        let first = crate::export::export_into(&config, id, &out, 0, 0).expect("export");
        let again = crate::export::export_into(&config, id, &out, 0, 0).expect("export again");
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("read the colour file-19700101-0000.md")
        );
        assert_eq!(
            again.file_name().and_then(|n| n.to_str()),
            Some("read the colour file-19700101-0000-2.md")
        );
        let md = std::fs::read_to_string(&first).expect("read");
        for part in [
            "# read the colour file",
            "read the colour file",
            "Used read_file",
            "Blue suits it.",
        ] {
            assert!(md.contains(part), "{part} missing from {md}");
        }
    }

    #[test]
    fn tool_steps_fold_into_one_muted_line() {
        let (config, workspace) = (temp_dir("tools-cfg"), temp_dir("tools-ws"));
        std::fs::write(workspace.join("a.txt"), "alpha").expect("seed");
        let id = "shell-history-tools";
        turn(
            id,
            &config,
            &workspace,
            Model::new("It says alpha.", true),
            "read a.txt",
        );
        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(
            shown.lines,
            vec![
                msg("m-0", Role::User, "read a.txt"),
                read_step(&shown, "alpha"),
                msg("m-1", Role::Assistant, "It says alpha."),
            ]
        );
    }

    #[test]
    fn a_reopened_chat_says_which_step_failed_and_what_it_said() {
        let (config, workspace) = (temp_dir("failed-cfg"), temp_dir("failed-ws"));
        let id = "shell-history-failed-step";
        // There is no a.txt to read.
        turn(
            id,
            &config,
            &workspace,
            Model::thinking("The folder holds no a.txt.", "The file is missing."),
            "read a.txt",
        );
        let shown = load(&config, id, LOAD_CAP).expect("load");
        let roles: Vec<Role> = shown.lines.iter().map(|l| l.role).collect();
        assert_eq!(
            roles,
            [Role::User, Role::Tools, Role::Thought, Role::Assistant]
        );
        let step = &shown.lines[1].steps[0];
        assert_eq!(step.status, StepStatus::Failed);
        assert!(!step.output.is_empty());
        let sent = serde_json::to_value(&shown.lines[1]).expect("json");
        assert_eq!(sent["steps"][0]["callId"], "call-1");
        assert_eq!(sent["steps"][0]["status"], "failed");
    }

    #[test]
    fn a_long_result_is_cut_and_a_call_that_never_finished_says_so() {
        let row = |call: &str, output: Option<String>| {
            let mut input = vec![InputItem::FunctionCall {
                call_id: call.into(),
                name: "read_file".into(),
                arguments: "é".repeat(401),
            }];
            input.extend(output.map(|output| InputItem::FunctionCallOutput {
                call_id: call.into(),
                output,
            }));
            input
        };
        let config = temp_dir("cut-cfg");
        let _config = ConfigGuard::set(&config);
        let id = "shell-history-cut";
        let items = [row("c1", Some("é".repeat(1_001))), row("c2", None)].concat();
        nyx_agent::record_turn(
            id,
            "/work",
            "m",
            &items,
            &nyx_agent::Usage::default(),
            "none",
            "read them",
        )
        .expect("saved");
        let lines = lines(&nyx_agent::load_session(id).expect("load"));
        let steps = &lines
            .iter()
            .find(|l| l.role == Role::Tools)
            .expect("tools")
            .steps;
        assert_eq!(steps[0].arguments, format!("{}…", "é".repeat(400)));
        assert_eq!(steps[0].output, format!("{}…", "é".repeat(1_000)));
        assert_eq!(steps[0].status, StepStatus::Completed);
        assert_eq!(
            (steps[1].output.as_str(), steps[1].status),
            ("", StepStatus::Unfinished)
        );
    }

    #[test]
    fn search_matches_titles_and_words_in_the_chat() {
        let (config, workspace) = (temp_dir("search-cfg"), temp_dir("search-ws"));
        turn(
            "shell-history-s1",
            &config,
            &workspace,
            Model::new("Try the BLUE one.", false),
            "pick a paint colour",
        );
        turn(
            "shell-history-s2",
            &config,
            &workspace,
            Model::new("Sure.", false),
            "plan a trip",
        );
        let ids = |rows: Vec<ChatRow>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(search(&config, "  Blue ")), vec!["shell-history-s1"]);
        assert_eq!(ids(search(&config, "TRIP")), vec!["shell-history-s2"]);
        assert_eq!(ids(search(&config, "kayak")), Vec::<String>::new());
        assert_eq!(search(&config, " ").len(), 2);
    }

    #[test]
    fn forgetting_a_message_keeps_it_from_the_next_turn() {
        let (config, workspace) = (temp_dir("forget-cfg"), temp_dir("forget-ws"));
        let id = "shell-history-forget";
        turn(
            id,
            &config,
            &workspace,
            Model::new("Hi.", false),
            "keep this",
        );
        turn(
            id,
            &config,
            &workspace,
            Model::new("Noted the fruit.", false),
            "the code is kumquat",
        );
        assert_eq!(forget(&config, id, false, None, 0), Err(NO_MESSAGE.into()));
        assert_eq!(
            forget(&config, "native-cabin-1", false, Some("x"), 0),
            Err(NOT_SHELL.into())
        );
        assert_eq!(
            forget(&config, id, false, Some("the code is kumquat"), 0),
            Ok(true)
        );
        // The reply to "keep this" goes whole; the later reply now follows it.
        assert_eq!(forget(&config, id, true, Some("keep this"), 0), Ok(true));
        assert_eq!(forget(&config, id, false, Some("never said"), 0), Ok(false));
        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(shown.lines, vec![msg("m-0", Role::User, "keep this")]);

        let next = Model::new("Ok.", false);
        turn(id, &config, &workspace, Arc::clone(&next), "what now");
        let sent = format!("{:?}", next.messages(0));
        assert!(
            !sent.contains("kumquat") && !sent.contains("fruit"),
            "{sent}"
        );
        assert!(sent.contains("keep this"), "{sent}");
    }

    #[test]
    fn rename_and_delete_change_only_the_shell_chat() {
        let (config, workspace) = (temp_dir("edit-cfg"), temp_dir("edit-ws"));
        let id = "shell-history-edit";
        turn(
            id,
            &config,
            &workspace,
            Model::new("Ok.", false),
            "first draft",
        );
        {
            // A cabin chat in the same folder stays off this page.
            let _config = ConfigGuard::set(&config);
            nyx_agent::rename_session("native-cabin-1", "Cabin chat").expect("cabin file");
        }
        assert_eq!(
            list(&config).into_iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id]
        );
        assert_eq!(
            load(&config, "native-cabin-1", LOAD_CAP),
            Err(NOT_SHELL.into())
        );
        assert_eq!(delete(&config, "native-cabin-1"), Err(NOT_SHELL.into()));
        assert!(config
            .join("sessions")
            .join("native-cabin-1.jsonl")
            .exists());

        assert_eq!(rename(&config, id, "  "), Err(NO_NAME.into()));
        rename(&config, id, "Final plan").expect("rename");
        assert_eq!(list(&config)[0].title, "Final plan");
        assert!(rename(&config, "shell-history-none", "Ghost").is_err());
        assert!(!config
            .join("sessions")
            .join("shell-history-none.jsonl")
            .exists());

        let file = config.join("sessions").join(format!("{id}.jsonl"));
        assert!(file.exists());
        let fork = {
            let _config = ConfigGuard::set(&config);
            nyx_agent::fork_session(id).expect("fork")
        };
        let fork_file = config.join("sessions").join(format!("{}.jsonl", fork.id));
        assert!(fork_file.exists());
        delete(&config, id).expect("delete");
        assert!(!file.exists());
        assert!(
            !fork_file.exists(),
            "a forked session holds a copy of the chat, so it goes too"
        );
        assert_eq!(list(&config), Vec::<ChatRow>::new());
        assert!(load(&config, id, LOAD_CAP).is_err());
    }

    fn applied_text(applied: crate::slash_ops::Applied) -> String {
        match applied.effect {
            crate::slash::Effect::Notice { text } => text,
            other => panic!("expected a notice, got {other:?}"),
        }
    }

    fn ctx<'a>(config: &'a Path, id: &'a str) -> crate::slash_ops::Ctx<'a> {
        crate::slash_ops::Ctx {
            config_dir: config,
            conversation_id: Some(id),
            bound: "",
            owned: None,
            code_session: false,
        }
    }

    #[test]
    fn rename_and_pin_act_on_the_chat_and_a_pinned_chat_lists_first() {
        use crate::slash::Op;
        use crate::slash_ops::run;
        let (config, workspace) = (temp_dir("pin-cfg"), temp_dir("pin-ws"));
        let _home = pin_home(&config.join("home"));
        let (older, newer) = ("shell-history-pin-a", "shell-history-pin-b");
        turn(
            older,
            &config,
            &workspace,
            Model::new("Ok.", false),
            "first",
        );
        turn(
            newer,
            &config,
            &workspace,
            Model::new("Ok.", false),
            "second",
        );
        let text = applied_text(
            run(Op::Rename("Pier light".into()), &ctx(&config, older)).expect("rename"),
        );
        assert_eq!(text, "Renamed to Pier light");
        assert_eq!(
            list(&config)
                .iter()
                .find(|r| r.id == older)
                .map(|r| r.title.as_str()),
            Some("Pier light")
        );
        assert!(list(&config).iter().all(|r| !r.pinned));
        let text = applied_text(run(Op::Pin, &ctx(&config, older)).expect("pin"));
        assert_eq!(text, "Pinned Pier light");
        let rows = list(&config);
        assert_eq!(rows[0].id, older);
        assert!(rows[0].pinned && !rows[1].pinned);
        assert_eq!(
            search(&config, "").first().map(|r| r.id.as_str()),
            Some(older)
        );
        let text = applied_text(run(Op::Pin, &ctx(&config, older)).expect("unpin"));
        assert_eq!(text, "Unpinned Pier light");
        assert!(list(&config).iter().all(|r| !r.pinned));
        // A chat that was never saved can't be renamed or pinned.
        assert_eq!(
            run(Op::Pin, &ctx(&config, "shell-history-pin-none")),
            Err("Send a message first. This chat isn't saved yet.".into())
        );
        assert_eq!(
            run(Op::Rename("x".into()), &ctx(&config, "native-cabin-1")),
            Err(NOT_SHELL.into())
        );
    }

    #[test]
    fn delete_asks_first_and_changes_nothing_until_yes() {
        use crate::slash::{Effect, Op};
        use crate::slash_ops::run;
        let (config, workspace) = (temp_dir("del-cfg"), temp_dir("del-ws"));
        let _home = pin_home(&config.join("home"));
        let id = "shell-history-del";
        turn(id, &config, &workspace, Model::new("Ok.", false), "first");
        run(Op::Rename("Pier light".into()), &ctx(&config, id)).expect("rename");
        run(Op::Pin, &ctx(&config, id)).expect("pin");
        let asked = run(Op::Delete { yes: false }, &ctx(&config, id)).expect("asks");
        assert_eq!(
            asked.effect,
            Effect::Confirm {
                prompt: "Delete Pier light? The chat and its files are removed for good.".into(),
                yes: "/delete yes".into(),
            }
        );
        assert_eq!(list(&config).len(), 1, "no yes, nothing deleted");
        assert!(config.join("sessions").join(format!("{id}.jsonl")).exists());
        let done = run(Op::Delete { yes: true }, &ctx(&config, id)).expect("deleted");
        assert_eq!(
            done.effect,
            Effect::Deleted {
                id: id.into(),
                title: "Pier light".into(),
            }
        );
        assert_eq!(list(&config), Vec::<ChatRow>::new());
        assert_eq!(pinned_ids(&config), Vec::<String>::new());
    }

    #[test]
    fn context_and_usage_read_the_saved_chat_and_the_browser_sees_only_its_own() {
        use crate::slash::Op;
        use crate::slash_ops::{run, Ctx};
        let (config, workspace) = (temp_dir("ctx-cfg"), temp_dir("ctx-ws"));
        let _home = pin_home(&config.join("home"));
        let id = "shell-history-ctx";
        turn(
            id,
            &config,
            &workspace,
            Model::new("Blue suits it.", false),
            "pick a colour",
        );
        let text = applied_text(run(Op::Context, &ctx(&config, id)).expect("context"));
        assert!(text.starts_with("1 turn · "), "{text}");
        assert!(text.contains(" tokens · ") && text.ends_with('%'), "{text}");
        let now = nyx_core::now_ms();
        nyx_core::run_metrics::append_run(
            &config,
            &nyx_core::run_metrics::RunMetrics {
                run: "shell-history-ctx:1".into(),
                class: "skill:colour".into(),
                result: nyx_core::outcome::OutcomeResult::Success,
                verified: true,
                cost_usd: 2.0,
                finished_at: now,
                at: now,
                model: "grok-test".into(),
                ..Default::default()
            },
            90,
        )
        .expect("metrics");
        nyx_core::run_metrics::append_run(
            &config,
            &nyx_core::run_metrics::RunMetrics {
                run: "shell-history-ctx:2".into(),
                class: "skill:colour".into(),
                result: nyx_core::outcome::OutcomeResult::Pending,
                cost_usd: 1.0,
                finished_at: now,
                at: now,
                model: "grok-test".into(),
                ..Default::default()
            },
            90,
        )
        .expect("metrics");
        let usage = applied_text(run(Op::Usage, &ctx(&config, id)).expect("usage"));
        // Total cost includes the pending run; accepted divisor excludes it.
        assert!(
            usage.contains("Today:") && usage.contains("$3.00 / accepted"),
            "{usage}"
        );
        assert!(usage.contains("1 pending (50%)"), "{usage}");
        assert!(
            usage.contains("by class (7d):") && usage.contains("skill:colour $3.00"),
            "{usage}"
        );
        assert!(
            usage.contains("by model (7d):") && usage.contains("grok-test $3.00"),
            "{usage}"
        );
        let mine = |c: &str| c == id;
        let browser = Ctx {
            config_dir: &config,
            conversation_id: Some(id),
            bound: "",
            owned: Some(&mine),
            code_session: false,
        };
        assert!(run(Op::Context, &browser).is_ok());
        let sessions = applied_text(run(Op::Sessions, &browser).expect("sessions"));
        assert_eq!(sessions, "pick a colour");
        let other = Ctx {
            conversation_id: Some("shell-someone-else"),
            ..browser
        };
        assert_eq!(
            run(Op::Context, &other),
            Err(crate::remote::NOT_YOURS.to_string())
        );
        // On this computer /sessions opens History.
        let here = run(Op::Sessions, &ctx(&config, id)).expect("sessions");
        assert_eq!(here.effect, crate::slash::Effect::Open { view: "history" });
    }

    #[test]
    fn rewind_files_restores_a_checkpointed_file_only_after_a_yes() {
        use crate::slash::{Effect, Op};
        use crate::slash_ops::run;
        let config = temp_dir("rw-cfg");
        let _home = pin_home(&config.join("home"));
        let work = temp_dir("rw-ws");
        let id = "shell-history-rewind";
        let file = work.join("notes.txt");
        std::fs::write(&file, "before").expect("seed");
        {
            let _config = ConfigGuard::set(&config);
            nyx_agent::begin_step(id).expect("step");
            nyx_agent::before_write(&file).expect("copy");
            // A newer step that saved nothing: the filesystem root is never walked.
            nyx_agent::begin_step(id).expect("step");
            let root = work.ancestors().last().expect("root");
            nyx_agent::before_shell(root, "make");
        }
        std::fs::write(&file, "after").expect("edit");
        let list_text = applied_text(run(Op::RewindList, &ctx(&config, id)).expect("list"));
        assert!(list_text.contains("notes.txt"), "{list_text}");
        let asked = run(Op::RewindFiles { yes: false }, &ctx(&config, id)).expect("asks");
        let Effect::Confirm { prompt, yes } = asked.effect else {
            panic!("expected a question");
        };
        assert!(prompt.contains("notes.txt"), "{prompt}");
        assert!(
            prompt.contains("Step 2 can't be undone: a shell command's changes"),
            "{prompt}"
        );
        assert_eq!(yes, "/rewind files yes");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "after");
        applied_text(run(Op::RewindFiles { yes: true }, &ctx(&config, id)).expect("restore"));
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "before");
        assert_eq!(
            run(Op::RewindStep(99), &ctx(&config, id)),
            Err("No checkpoint for step 99".to_string())
        );
        assert_eq!(
            applied_text(run(Op::RewindNone, &ctx(&config, id)).expect("none")),
            crate::slash_ops::REWIND_NA
        );
        assert_eq!(
            run(
                Op::RewindFiles { yes: true },
                &ctx(&config, "shell-history-no-steps")
            ),
            Err("No agent file checkpoints yet. Edit a file in this chat first.".to_string())
        );
    }

    #[test]
    fn a_saved_chat_exports_as_html_and_json() {
        let (config, workspace) = (temp_dir("fmt-cfg"), temp_dir("fmt-ws"));
        let out = temp_dir("fmt-out");
        let id = "shell-history-fmt";
        turn(
            id,
            &config,
            &workspace,
            Model::new("Blue suits it.", false),
            "pick a colour",
        );
        let html =
            crate::export::export_into_as(&config, id, &out, 0, 0, nyx_core::ChatExport::Html)
                .expect("html");
        assert_eq!(
            html.file_name().and_then(|n| n.to_str()),
            Some("pick a colour-19700101-0000.html")
        );
        let page = std::fs::read_to_string(&html).expect("read");
        for part in ["pick a colour", "Blue suits it."] {
            assert!(page.contains(part), "{part} missing from {page}");
        }
        let json =
            crate::export::export_into_as(&config, id, &out, 0, 0, nyx_core::ChatExport::Json)
                .expect("json");
        assert_eq!(
            json.file_name().and_then(|n| n.to_str()),
            Some("pick a colour-19700101-0000.json")
        );
        let raw = std::fs::read_to_string(&json).expect("read");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
        assert!(value.is_object(), "{raw}");
        assert!(
            raw.contains("Blue suits it.") && raw.contains("pick a colour"),
            "{raw}"
        );
    }

    fn node(
        id: &str,
        name: &str,
        kind: ProjectKind,
        path: &str,
        parent: Option<&str>,
    ) -> ProjectNode {
        ProjectNode {
            id: id.into(),
            name: name.into(),
            kind,
            path: path.into(),
            parent: parent.map(str::to_string),
            open: true,
            remote_url: None,
            preferred_branch: None,
        }
    }

    #[test]
    fn a_chat_shows_the_project_attached_to_it_not_the_folder_it_ran_in() {
        let config = temp_dir("badge-cfg");
        let pier = temp_dir("badge-pier");
        turn(
            "shell-badge",
            &config,
            &pier,
            Model::new("Ok.", false),
            "chat while a project is open",
        );
        let row = |config: &Path| {
            list(config)
                .into_iter()
                .find(|r| r.id == "shell-badge")
                .expect("row")
        };
        assert_eq!(row(&config).project, None);
        crate::projects::chat::attach(&config, "shell-badge", &pier).expect("attach");
        let name = pier.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(row(&config).project, Some(name.clone()));
        let _ = std::fs::remove_dir_all(&pier);
        assert_eq!(
            row(&config).project,
            Some(name),
            "a missing folder keeps its badge"
        );
        crate::projects::chat::detach(&config, "shell-badge");
        assert_eq!(row(&config).project, None);
    }

    #[test]
    fn a_project_tree_loads_and_pin_moves_a_chat_to_the_top() {
        let config = temp_dir("tree-cfg");
        let ws = temp_dir("tree-ws");
        for (id, text) in [("shell-tree-a", "first"), ("shell-tree-b", "second")] {
            turn(id, &config, &ws, Model::new("Ok.", false), text);
        }
        crate::projects::save(
            &config,
            &[
                node("f1", "Boats", ProjectKind::Folder, "", None),
                node(
                    "p1",
                    "Pier",
                    ProjectKind::Project,
                    &ws.to_string_lossy(),
                    Some("f1"),
                ),
            ],
        )
        .expect("save projects");
        let nodes = project_nodes(&config).expect("nodes");
        assert_eq!(
            nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["Boats", "Pier"]
        );
        assert_eq!(nodes[1].parent.as_deref(), Some("f1"));
        assert!(list(&config).iter().all(|r| !r.pinned));
        assert!(toggle_pin(&config, "shell-tree-a").expect("pin"));
        let rows = list(&config);
        assert_eq!(rows[0].id, "shell-tree-a");
        assert!(rows[0].pinned && rows[1..].iter().all(|r| !r.pinned));
        assert!(!toggle_pin(&config, "shell-tree-a").expect("unpin"));
        assert!(list(&config).iter().all(|r| !r.pinned));
    }

    #[test]
    fn delete_all_deletes_nothing_until_the_armed_second_click() {
        let (config, workspace) = (temp_dir("all-cfg"), temp_dir("all-ws"));
        for id in ["shell-all-a", "shell-all-b"] {
            turn(id, &config, &workspace, Model::new("Ok.", false), "hello");
        }
        toggle_pin(&config, "shell-all-a").expect("pin");
        let arm = Mutex::new(DeleteArm::default());
        let t0 = Instant::now();
        // First click arms: nothing is deleted.
        let first = delete_all(&config, &arm, t0).expect("first");
        assert_eq!(
            first,
            DeleteAll {
                state: Arm::Armed,
                count: 2,
                ids: Vec::new(),
                error: None,
            }
        );
        assert_eq!(list(&config).len(), 2);
        // A double-click's second half (100 ms later) keeps it armed.
        let quick = delete_all(&config, &arm, t0 + Duration::from_millis(100)).expect("quick");
        assert_eq!(quick.state, Arm::Armed);
        assert_eq!(list(&config).len(), 2);
        // Cancel disarms, so the next click only arms again.
        arm.lock().expect("arm").cancel();
        let again = delete_all(&config, &arm, t0 + Duration::from_secs(1)).expect("again");
        assert_eq!(again.state, Arm::Armed);
        assert_eq!(list(&config).len(), 2);
        // A second click after the 5 s window only re-arms.
        let late = delete_all(&config, &arm, t0 + Duration::from_secs(7)).expect("late");
        assert_eq!(late.state, Arm::Armed);
        assert_eq!(list(&config).len(), 2);
        // A real second click inside the window deletes every chat and pin.
        let done = delete_all(&config, &arm, t0 + Duration::from_secs(9)).expect("done");
        assert_eq!(
            done,
            DeleteAll {
                state: Arm::Deleted,
                count: 2,
                ids: vec!["shell-all-a".to_string(), "shell-all-b".to_string()],
                error: None,
            }
        );
        assert_eq!(list(&config), Vec::<ChatRow>::new());
        assert_eq!(pinned_ids(&config), Vec::<String>::new());
    }

    #[test]
    fn delete_all_deletes_exactly_the_chats_the_armed_click_named() {
        let (config, workspace) = (temp_dir("named-cfg"), temp_dir("named-ws"));
        for id in ["shell-named-a", "shell-named-b", "shell-named-c"] {
            turn(id, &config, &workspace, Model::new("Ok.", false), "hello");
        }
        let arm = Mutex::new(DeleteArm::default());
        let t0 = Instant::now();
        let asked = delete_all(&config, &arm, t0).expect("arms");
        assert_eq!((asked.state, asked.count), (Arm::Armed, 3));
        // A chat that starts after the question was never named in it.
        turn(
            "shell-named-late",
            &config,
            &workspace,
            Model::new("Ok.", false),
            "started after the question",
        );
        // A too-quick second click still asks about the same three.
        let quick = delete_all(&config, &arm, t0 + Duration::from_millis(100)).expect("quick");
        assert_eq!((quick.state, quick.count), (Arm::Armed, 3));
        let done = delete_all(&config, &arm, t0 + Duration::from_secs(2)).expect("deletes");
        let mut gone = done.ids.clone();
        gone.sort();
        assert_eq!(gone, ["shell-named-a", "shell-named-b", "shell-named-c"]);
        assert_eq!((done.state, done.count), (Arm::Deleted, 3));
        assert_eq!(
            list(&config).into_iter().map(|r| r.id).collect::<Vec<_>>(),
            ["shell-named-late"]
        );
    }

    #[test]
    fn delete_all_takes_each_chats_fork_and_pin_and_leaves_the_rest() {
        let (config, workspace) = (temp_dir("batch-cfg"), temp_dir("batch-ws"));
        for id in ["shell-batch-a", "shell-batch-b", "shell-batch-c"] {
            turn(id, &config, &workspace, Model::new("Ok.", false), "hello");
        }
        toggle_pin(&config, "shell-batch-b").expect("pin");
        let fork = {
            let _config = ConfigGuard::set(&config);
            nyx_agent::rename_session("cabin-batch-keep", "Cabin chat").expect("cabin file");
            nyx_agent::fork_session("shell-batch-a").expect("fork")
        };
        let sessions = config.join("sessions");
        assert!(sessions.join(format!("{}.jsonl", fork.id)).exists());
        let arm = Mutex::new(DeleteArm::default());
        let t0 = Instant::now();
        delete_all(&config, &arm, t0).expect("arms");
        let done = delete_all(&config, &arm, t0 + Duration::from_secs(1)).expect("deletes");
        let mut gone = done.ids.clone();
        gone.sort();
        assert_eq!(gone, ["shell-batch-a", "shell-batch-b", "shell-batch-c"]);
        let mut left: Vec<String> = std::fs::read_dir(&sessions)
            .expect("sessions")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["cabin-batch-keep.jsonl"], "the fork goes too");
        assert_eq!(
            std::fs::read_to_string(config.join("shell-pins.json")).expect("pins"),
            "[]"
        );
    }

    #[test]
    fn cancel_never_waits_on_the_deleting() {
        let (config, workspace) = (temp_dir("lock-cfg"), temp_dir("lock-ws"));
        turn(
            "shell-lock-a",
            &config,
            &workspace,
            Model::new("Ok.", false),
            "hello",
        );
        let arm = Mutex::new(DeleteArm::default());
        let t0 = Instant::now();
        delete_all(&config, &arm, t0).expect("arms");
        let mut free = None;
        let done = delete_all_with(&config, &arm, t0 + Duration::from_secs(1), |dir, ids| {
            // Cancel is a main-thread command that takes this lock.
            free = Some(arm.try_lock().is_ok());
            delete_chats(dir, ids)
        })
        .expect("deletes");
        assert_eq!(free, Some(true), "the arm stayed locked while deleting");
        assert_eq!(done.ids, ["shell-lock-a"]);
    }

    #[test]
    fn deleting_that_stops_part_way_names_the_chats_that_went() {
        let (config, workspace) = (temp_dir("part-cfg"), temp_dir("part-ws"));
        for id in ["shell-part-a", "shell-part-b"] {
            turn(id, &config, &workspace, Model::new("Ok.", false), "hello");
        }
        toggle_pin(&config, "shell-part-a").expect("pin");
        // The second id is not one of this app's chats, so it stops there.
        let ids = ["shell-part-a", "cabin-part-x", "shell-part-b"].map(String::from);
        assert_eq!(
            delete_chats(&config, &ids),
            Deleted {
                gone: vec!["shell-part-a".to_string()],
                failed: Some(NOT_SHELL.to_string()),
            }
        );
        let left: Vec<String> = list(&config).into_iter().map(|r| r.id).collect();
        assert_eq!(left, ["shell-part-b"]);
        assert_eq!(pinned_ids(&config), Vec::<String>::new());
    }

    #[test]
    fn delete_all_that_fails_part_way_still_answers_with_the_chats_it_deleted() {
        let (config, workspace) = (temp_dir("partall-cfg"), temp_dir("partall-ws"));
        for id in ["shell-partall-a", "shell-partall-b"] {
            turn(id, &config, &workspace, Model::new("Ok.", false), "hello");
        }
        let arm = Mutex::new(DeleteArm::default());
        let t0 = Instant::now();
        delete_all(&config, &arm, t0).expect("arms");
        // One chat goes; the other one's file can't be removed.
        let done = delete_all_with(&config, &arm, t0 + Duration::from_secs(1), |_, ids| {
            let mut named = ids.to_vec();
            named.sort();
            assert_eq!(named, ["shell-partall-a", "shell-partall-b"]);
            Deleted {
                gone: vec!["shell-partall-a".to_string()],
                failed: Some("Access is denied.".to_string()),
            }
        });
        assert_eq!(
            done,
            Ok(DeleteAll {
                state: Arm::Deleted,
                count: 1,
                ids: vec!["shell-partall-a".to_string()],
                error: Some("Access is denied.".to_string()),
            })
        );
        // The page reads the reason from `error`; an answer with none has no
        // such field.
        assert_eq!(
            serde_json::to_value(done.expect("answer")).expect("json"),
            serde_json::json!({
                "state": "deleted",
                "count": 1,
                "ids": ["shell-partall-a"],
                "error": "Access is denied.",
            })
        );
        assert_eq!(
            serde_json::to_value(
                delete_all(&config, &arm, t0 + Duration::from_secs(2)).expect("arms")
            )
            .expect("json"),
            serde_json::json!({ "state": "armed", "count": 2, "ids": [] })
        );
        // With no chat deleted, the error is the whole answer.
        let none = delete_all_with(&config, &arm, t0 + Duration::from_secs(3), |_, _| Deleted {
            gone: Vec::new(),
            failed: Some("Access is denied.".to_string()),
        });
        assert_eq!(none, Err("Access is denied.".to_string()));
    }

    #[test]
    fn viewing_a_cabin_chat_with_a_torn_last_line_leaves_its_file_as_it_is() {
        use std::io::Write;
        let (config, workspace) = (temp_dir("torn-cfg"), temp_dir("torn-ws"));
        let cli_home = temp_dir("torn-cli");
        turn(
            "cabin-torn",
            &config,
            &workspace,
            Model::new("Cabin reply.", false),
            "from the cabin",
        );
        let file = config.join("sessions").join("cabin-torn.jsonl");
        // The cabin is part-way through appending its next record.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .expect("open")
            .write_all(br#"{"type":"message","role":"user","content":[{"type":"input_te"#)
            .expect("torn tail");
        let before = std::fs::read_to_string(&file).expect("before");
        let shown = view_read_only(&config, Some(&cli_home), "cabin-torn", 50).expect("cabin view");
        assert_eq!(
            shown.lines,
            vec![
                line(Role::User, "from the cabin"),
                line(Role::Assistant, "Cabin reply.")
            ]
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("after"),
            before,
            "a read-only view rewrote the cabin's file"
        );
    }

    #[test]
    fn a_cli_session_over_the_read_cap_opens_and_shows_its_newest_lines() {
        let config = temp_dir("big-cfg");
        let cli_home = temp_dir("big-cli");
        let cli_id = "0198f2a4-aaaa-7d2e-9a3f-5c6d7e8f9a0c";
        let dir = cli_home.join("sessions").join(cli_id);
        std::fs::create_dir_all(&dir).expect("cli dir");
        // 65-byte records, so the 2 MB mark counted from either end falls
        // inside a three-byte box-drawing character.
        let record = "{\"type\":\"user\",\"content\":\"────────────\"}\n";
        assert_eq!(record.len(), 65);
        let mut raw = record.repeat(32_323);
        raw.push_str("{\"type\":\"assistant\",\"content\":\"The newest line.\"}\n");
        assert_eq!(raw.len() as u64, CLI_VIEW_BYTES + 3_893);
        std::fs::write(dir.join("chat_history.jsonl"), raw).expect("cli file");
        let shown = view_read_only(&config, Some(&cli_home), cli_id, 50).expect("opens");
        assert_eq!(shown.lines.len(), 50);
        assert_eq!(
            shown.lines.last(),
            Some(&line(Role::Assistant, "The newest line."))
        );
        assert_eq!(shown.lines[0], line(Role::User, "────────────"));
        // The cut drops the first 60 records; 32,264 lines are read.
        assert_eq!(shown.earlier, 32_214);
        let _ = std::fs::remove_dir_all(&cli_home);
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_session_file_that_is_a_link_is_never_opened() {
        let config = temp_dir("link-cfg");
        let cli_home = temp_dir("link-cli");
        // A stand-in for the CLI's credentials file; the real one is never touched.
        std::fs::write(
            cli_home.join("auth.json"),
            "{\"type\":\"user\",\"content\":\"FAKE-AUTH-LINE\"}\n",
        )
        .expect("fake auth");
        let cli_id = "0198f2a4-bbbb-7d2e-9a3f-5c6d7e8f9a0d";
        let dir = cli_home.join("sessions").join(cli_id);
        std::fs::create_dir_all(&dir).expect("cli dir");
        std::os::unix::fs::symlink("../../auth.json", dir.join("chat_history.jsonl"))
            .expect("link");
        let listed = read_only(&config, Some(&cli_home), "");
        assert_eq!(
            listed
                .iter()
                .map(|r| (r.id.as_str(), r.title.as_str()))
                .collect::<Vec<_>>(),
            [(cli_id, cli_id)]
        );
        // The listing hands out no file for it, so there is nothing to open.
        let shown = view_read_only(&config, Some(&cli_home), cli_id, 50);
        assert_eq!(shown, Err(NOT_READ_ONLY.to_string()));
        // Asked for by path, the link and a file beside the sessions are
        // refused too; a session's own file reads.
        assert_eq!(cli_text(&cli_home, &dir.join("chat_history.jsonl")), None);
        assert_eq!(cli_text(&cli_home, &cli_home.join("auth.json")), None);
        std::fs::write(dir.join("notes.md"), "# Harbor\n").expect("own file");
        assert_eq!(
            cli_text(&cli_home, &dir.join("notes.md")),
            Some("# Harbor\n".to_string())
        );
        // A linked folder that leads back out of the sessions is refused.
        std::os::unix::fs::symlink(&cli_home, dir.join("up")).expect("folder link");
        assert_eq!(cli_text(&cli_home, &dir.join("up").join("auth.json")), None);
        let _ = std::fs::remove_dir_all(&cli_home);
    }

    #[test]
    fn cli_and_cabin_chats_list_read_only_and_never_open_for_writing() {
        let (config, workspace) = (temp_dir("ro-cfg"), temp_dir("ro-ws"));
        let cli_home = temp_dir("ro-cli");
        let cli_id = "0198f2a4-7b1c-7d2e-9a3f-5c6d7e8f9a0b";
        let dir = cli_home.join("sessions").join(cli_id);
        std::fs::create_dir_all(&dir).expect("cli dir");
        std::fs::write(
            dir.join("chat_history.jsonl"),
            concat!(
                r#"{"type":"user","content":[{"text":"<user_query>Sketch the harbor wall</user_query>"}]}"#,
                "\n",
                r#"{"type":"assistant","content":[{"text":"Here is a sketch."}]}"#,
                "\n"
            ),
        )
        .expect("cli file");
        turn(
            "shell-ro-own",
            &config,
            &workspace,
            Model::new("Ok.", false),
            "mine",
        );
        turn(
            "cabin-ro-thread",
            &config,
            &workspace,
            Model::new("Cabin reply.", false),
            "from the cabin",
        );

        let rows = read_only(&config, Some(&cli_home), "");
        let mut ids: Vec<(&str, &str)> = rows.iter().map(|r| (r.id.as_str(), r.source)).collect();
        ids.sort();
        assert_eq!(ids, [(cli_id, "cli"), ("cabin-ro-thread", "cabin")]);
        assert_eq!(
            read_only(&config, Some(&cli_home), "harbor").len(),
            1,
            "search narrows by title"
        );

        let cli = view_read_only(&config, Some(&cli_home), cli_id, 50).expect("cli view");
        assert_eq!(cli.lines.len(), 2);
        assert_eq!(cli.lines[0].role, Role::User);
        assert!(cli.lines[0].text.contains("Sketch the harbor wall"));
        assert_eq!(line(Role::Assistant, "Here is a sketch."), cli.lines[1]);
        let cabin =
            view_read_only(&config, Some(&cli_home), "cabin-ro-thread", 50).expect("cabin view");
        assert_eq!(cabin.lines[0], line(Role::User, "from the cabin"));
        assert_eq!(cabin.lines[1], line(Role::Assistant, "Cabin reply."));
        // The shell's own chats and unknown ids never open this way, and
        // nothing here renames or deletes a read-only chat.
        assert_eq!(
            view_read_only(&config, Some(&cli_home), "shell-ro-own", 50),
            Err(NOT_READ_ONLY.into())
        );
        assert_eq!(
            view_read_only(&config, Some(&cli_home), "../escape", 50),
            Err(NOT_READ_ONLY.into())
        );
        assert_eq!(
            rename(&config, "cabin-ro-thread", "x"),
            Err(NOT_SHELL.into())
        );
        assert_eq!(delete(&config, "cabin-ro-thread"), Err(NOT_SHELL.into()));
        assert_eq!(
            list(&config).len(),
            1,
            "only the shell's own chat is the shell's"
        );
    }

    #[test]
    fn a_step_search_finds_a_fixture_tool_call_in_this_apps_chats_only() {
        use nyx_agent::harness::{append_span, AccessMode, Span};
        let (config, workspace) = (temp_dir("step-cfg"), temp_dir("step-ws"));
        turn(
            "shell-step-a",
            &config,
            &workspace,
            Model::new("Ok.", false),
            "make a note",
        );
        let step = |chat: &str, turn: u32, tool: &str, claim: &str| {
            Span::soft_allow(
                chat,
                tool,
                "{}",
                "ok",
                claim,
                AccessMode::Supervised,
                "grok_build",
            )
            .in_turn(chat, turn)
        };
        append_span(
            &config,
            &step("shell-step-a", 2, "write_file", "write notes.md"),
        )
        .expect("span");
        append_span(
            &config,
            &step("cabin-elsewhere", 1, "write_file", "write notes.md"),
        )
        .expect("span");
        let hits = step_search(&config, "write notes");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].chat, "shell-step-a");
        assert_eq!(hits[0].turn, 2);
        assert!(
            hits[0].line.contains("turn 2 · write_file · allow"),
            "{}",
            hits[0].line
        );
        assert_eq!(
            step_search(&config, "nothing like this"),
            Vec::<StepRow>::new()
        );
        assert_eq!(step_search(&config, "  "), Vec::<StepRow>::new());
    }

    #[test]
    fn reply_quote_and_reactions_persist_through_load_with_model_and_route() {
        let (config, workspace) = (temp_dir("reply-react-cfg"), temp_dir("reply-react-ws"));
        let id = "shell-history-reply-react";
        turn(
            id,
            &config,
            &workspace,
            Model::new("First answer from agent.", false),
            "hello",
        );
        {
            let _guard = ConfigGuard::set(&config);
            nyx_agent::append_turn_route(id, "m-1", "grok-4.20", "xai/medium", None, None)
                .expect("turn route");
        }
        let quoted = nyx_core::chat_meta::format_reply_context(&nyx_core::chat_meta::ReplyRef {
            id: "m-1".into(),
            role: "assistant".into(),
            text: "First answer from agent.".into(),
        });
        let follow_up_model = Model::new("Got the quote.", false);
        turn(
            id,
            &config,
            &workspace,
            Arc::clone(&follow_up_model),
            &format!("{quoted}follow up question"),
        );
        let sent = follow_up_model.messages(0);
        assert!(
            sent.iter().any(|(role, body)| {
                role == "user"
                    && body.contains("[Replying to message m-1: \"First answer from agent.\"]")
                    && body.contains("<!--reply:")
                    && body.contains("follow up question")
            }),
            "agent must receive quoted id and text: {sent:?}"
        );

        let user_pills = toggle_reaction(&config, id, "m-0", "🔥").expect("react to user message");
        assert_eq!(user_pills.len(), 1);
        assert_eq!(user_pills[0].message_id, "m-0");
        assert_eq!(user_pills[0].emoji, "🔥");
        assert_eq!(user_pills[0].model, None);
        assert_eq!(user_pills[0].route, None);

        let agent_pills =
            toggle_reaction(&config, id, "m-1", "👍").expect("react to assistant message");
        assert_eq!(agent_pills.len(), 1);
        assert_eq!(agent_pills[0].message_id, "m-1");
        assert_eq!(agent_pills[0].emoji, "👍");
        assert_eq!(agent_pills[0].rating, Some(1));
        assert_eq!(agent_pills[0].model.as_deref(), Some("grok-4.20"));
        assert_eq!(agent_pills[0].route.as_deref(), Some("xai/medium"));

        let switched = toggle_reaction(&config, id, "m-1", "❤️").expect("add second emoji");
        assert_eq!(switched.len(), 2);
        let after_remove = toggle_reaction(&config, id, "m-1", "👍").expect("toggle 👍 off");
        assert_eq!(after_remove.len(), 1);
        assert_eq!(after_remove[0].emoji, "❤️");

        let shown = load(&config, id, LOAD_CAP).expect("load");
        assert_eq!(shown.lines[0].id.as_deref(), Some("m-0"));
        assert_eq!(shown.lines[0].reactions.len(), 1);
        assert_eq!(shown.lines[0].reactions[0].emoji, "🔥");

        assert_eq!(shown.lines[1].id.as_deref(), Some("m-1"));
        assert_eq!(shown.lines[1].reactions.len(), 1);
        assert_eq!(shown.lines[1].reactions[0].emoji, "❤️");
        assert_eq!(
            shown.lines[1].reactions[0].model.as_deref(),
            Some("grok-4.20")
        );
        assert_eq!(
            shown.lines[1].reactions[0].route.as_deref(),
            Some("xai/medium")
        );

        assert_eq!(shown.lines[2].id.as_deref(), Some("m-2"));
        assert_eq!(shown.lines[2].text, "follow up question");
        assert_eq!(
            shown.lines[2].reply_to,
            Some(nyx_core::chat_meta::ReplyRef {
                id: "m-1".into(),
                role: "assistant".into(),
                text: "First answer from agent.".into(),
            })
        );
    }

    #[test]
    fn compacted_chat_lines_keep_full_history_and_hide_artifacts() {
        let (config, workspace) = (temp_dir("compact-hist-cfg"), temp_dir("compact-hist-ws"));
        let id = "shell-compact-history";
        turn(
            id,
            &config,
            &workspace,
            Model::new("On it.", false),
            "fix the dock",
        );
        turn(
            id,
            &config,
            &workspace,
            Model::new("Done.", false),
            "and the bar",
        );
        {
            let _guard = ConfigGuard::set(&config);
            let summary = nyx_agent::InputItem::Message {
                role: "user".into(),
                content: vec![nyx_agent::ContentPart::InputText(
                    "This session is being continued from a previous conversation that ran out of context. \
                     The summary below covers the earlier portion of the conversation.\n\n\
                     <conversation_summary>\nFixed the dock and the bar.\n</conversation_summary>"
                        .into(),
                )],
            };
            let ledger = nyx_agent::InputItem::Message {
                role: "user".into(),
                content: vec![nyx_agent::ContentPart::InputText(
                    "<harness_ledger>\nKept by the app from the tool calls themselves.\n\
                     Files written:\n- /home/user/SPEC.md\n</harness_ledger>"
                        .into(),
                )],
            };
            let rules = nyx_agent::InputItem::Message {
                role: "user".into(),
                content: vec![nyx_agent::ContentPart::InputText(
                    "<standing_rules>\nKeep it short.\n\
                     <dangerous_actions>\nnone\n</dangerous_actions>\n</standing_rules>"
                        .into(),
                )],
            };
            let roof_ask = nyx_agent::InputItem::Message {
                role: "user".into(),
                content: vec![nyx_agent::ContentPart::InputText("now the roof".into())],
            };
            let roof_reply = nyx_agent::InputItem::Message {
                role: "assistant".into(),
                content: vec![nyx_agent::ContentPart::InputText("Roof done.".into())],
            };
            nyx_agent::record_compacted_turn(
                id,
                "",
                "grok-4.20",
                &[summary, ledger, rules, roof_ask, roof_reply],
                (2, 0),
                &[],
                &nyx_agent::Usage::default(),
                "",
            )
            .expect("compaction");
        }
        let transcript = load(&config, id, LOAD_CAP).expect("load compacted");
        let texts: Vec<&str> = transcript.lines.iter().map(|line| line.text.as_str()).collect();
        assert!(texts.contains(&"fix the dock"), "{texts:?}");
        assert!(texts.contains(&"On it."), "{texts:?}");
        assert!(texts.contains(&"and the bar"), "{texts:?}");
        assert!(texts.contains(&"Done."), "{texts:?}");
        assert!(texts.contains(&"now the roof"), "{texts:?}");
        assert!(texts.contains(&"Roof done."), "{texts:?}");
        for artifact in [
            "This session is being continued",
            "<harness_ledger>",
            "<standing_rules>",
            "<conversation_summary>",
            "<dangerous_actions>",
        ] {
            assert!(
                texts.iter().all(|t| !t.contains(artifact)),
                "artifact {artifact:?} in {texts:?}"
            );
        }
    }

    #[test]
    fn reactions_remap_on_forget_clear_on_compaction_and_toggle_pin_is_concurrent_safe() {
        let (config, workspace) = (temp_dir("remap-pin-cfg"), temp_dir("remap-pin-ws"));
        let id = "shell-remap-drift";
        turn(
            id,
            &config,
            &workspace,
            Model::new("first answer", false),
            "first ask",
        );
        turn(
            id,
            &config,
            &workspace,
            Model::new("second answer", false),
            "second ask",
        );
        {
            let _guard = ConfigGuard::set(&config);
            nyx_agent::append_turn_route(id, "m-1", "grok-4.20", "xai/medium", None, None)
                .expect("route");
        }
        toggle_reaction(&config, id, "m-1", "👍").expect("react first answer");
        toggle_reaction(&config, id, "m-3", "❤️").expect("react second answer");

        // Forget first ask (m-0): surviving messages shift (m-1 -> m-0, m-2 -> m-1, m-3 -> m-2).
        assert_eq!(forget(&config, id, false, Some("first ask"), 0), Ok(true));
        let after_forget = load(&config, id, LOAD_CAP).expect("load after forget");
        assert_eq!(after_forget.lines[0].text, "first answer");
        assert_eq!(after_forget.lines[0].id.as_deref(), Some("m-0"));
        assert_eq!(after_forget.lines[0].reactions.len(), 1);
        assert_eq!(after_forget.lines[0].reactions[0].emoji, "👍");
        assert_eq!(after_forget.lines[1].text, "second ask");
        assert!(after_forget.lines[1].reactions.is_empty());
        assert_eq!(after_forget.lines[2].text, "second answer");
        assert_eq!(after_forget.lines[2].reactions.len(), 1);
        assert_eq!(after_forget.lines[2].reactions[0].emoji, "❤️");

        // Compaction clears pre-compaction reaction ids so they never attach onto kept turns.
        {
            let _guard = ConfigGuard::set(&config);
            nyx_agent::record_compaction(
                id,
                "",
                "grok-4.20",
                &[nyx_agent::InputItem::Message {
                    role: "user".into(),
                    content: vec![nyx_agent::ContentPart::InputText("fresh".into())],
                }],
                &nyx_agent::Usage::default(),
                "",
            )
            .expect("compaction");
        }
        let after_compact = load(&config, id, LOAD_CAP).expect("load after compact");
        // Full history stays; pre-compaction reaction ids were cleared.
        assert!(
            after_compact
                .lines
                .iter()
                .any(|line| line.text == "first answer"),
            "{:?}",
            after_compact.lines
        );
        assert!(after_compact
            .lines
            .iter()
            .all(|line| line.reactions.is_empty()));

        // Concurrent toggle_pin across 8 chats loses zero pins.
        let mut chat_ids = Vec::new();
        for idx in 0..8 {
            let cid = format!("shell-pin-conc-{idx}");
            turn(&cid, &config, &workspace, Model::new("ok", false), "hi");
            chat_ids.push(cid);
        }
        std::thread::scope(|s| {
            for cid in &chat_ids {
                let cfg = &config;
                s.spawn(move || {
                    assert_eq!(toggle_pin(cfg, cid), Ok(true));
                });
            }
        });
        let saved = pinned_ids(&config);
        for cid in &chat_ids {
            assert!(saved.contains(cid), "missing pin {cid} in {saved:?}");
        }
    }

    #[test]
    fn a_pulse_cards_chat_lists_loads_reacts_and_deletes() {
        let (config, workspace) = (temp_dir("pulse-cfg"), temp_dir("pulse-ws"));
        let id = crate::pulse::card_chat_id("crash-history");
        turn(
            &id,
            &config,
            &workspace,
            Model::new("More.", false),
            "Tell me more.",
        );
        let listed: Vec<String> = list(&config).into_iter().map(|row| row.id).collect();
        assert_eq!(listed, ["shell-pulse-crash-history"]);
        let shown = load(&config, &id, LOAD_CAP).expect("load");
        assert_eq!(shown.lines[0].text, "Tell me more.");
        let pills = toggle_reaction(&config, &id, "m-1", "👍").expect("react");
        assert_eq!(pills[0].emoji, "👍");
        assert_eq!(live_pulse_chat(&config, &id), id);

        // Discussing the card again after a delete opens a chat that saves.
        crate::chat_tabs::soft_delete_tab(&config, &id, nyx_core::now_ms()).expect("trash");
        let second = live_pulse_chat(&config, &id);
        assert_eq!(second, "shell-pulse-crash-history__2");
        delete(&config, &id).expect("delete");
        assert!(load(&config, &id, LOAD_CAP).is_err());
        assert_eq!(live_pulse_chat(&config, &id), second);
        turn(
            &second,
            &config,
            &workspace,
            Model::new("Again.", false),
            "Once more.",
        );
        assert_eq!(
            load(&config, &second, LOAD_CAP).expect("saved").lines[0].text,
            "Once more."
        );
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn old_pulse_chats_move_under_the_shell_prefix_once() {
        let config = temp_dir("pulse-migrate");
        let sessions = config.join("sessions");
        let attach = sessions.join("pulse-x").join("attach");
        std::fs::create_dir_all(&attach).expect("attach");
        std::fs::write(attach.join("a.md"), "notes").expect("file");
        let line = format!(
            "read this\nFile a.md is on this computer at {}. Read it yourself. Do not ask for the contents to be pasted.",
            attach.join("a.md").display()
        );
        {
            let _config = ConfigGuard::set(&config);
            crate::agent::save_bench_exchange("pulse-x", "/home/user", &line, "Read it.")
                .expect("save");
            crate::agent::save_bench_exchange("cabin-1", "/home/user", "hi", "Hello.")
                .expect("save");
        }
        std::fs::write(sessions.join("pulse-x.todos.json"), "[]").expect("todos");
        crate::turns::note_sent(&config, "pulse-x", "read this", &nyx_core::Typed::nothing())
            .expect("mark");
        let file = std::fs::File::options()
            .write(true)
            .open(sessions.join("pulse-x.jsonl"))
            .expect("open");
        let then = std::time::SystemTime::now() + Duration::from_secs(3600);
        file.set_modified(then).expect("mtime");
        drop(file);

        migrate_pulse_chats(&config);
        migrate_pulse_chats(&config);

        let rows = list(&config);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "shell-pulse-x");
        assert!(
            rows[0].updated > nyx_core::now_ms() + 3_000_000,
            "keeps its time"
        );
        let moved = sessions.join("shell-pulse-x").join("attach").join("a.md");
        assert_eq!(std::fs::read_to_string(&moved).expect("moved"), "notes");
        let shown = load(&config, "shell-pulse-x", LOAD_CAP).expect("load");
        assert_eq!(shown.id, "shell-pulse-x");
        assert!(
            shown.lines[0].text.contains(&moved.display().to_string()),
            "{:?}",
            shown.lines[0]
        );
        assert!(sessions.join("shell-pulse-x.todos.json").is_file());
        assert!(!sessions.join("pulse-x.jsonl").exists());
        assert!(!sessions.join("pulse-x").exists());
        assert!(sessions.join("cabin-1.jsonl").is_file());
        let again: nyx_core::Typed =
            serde_json::from_value(serde_json::json!("read this")).expect("typed");
        assert_eq!(
            crate::turns::typed_in(&config, "shell-pulse-x", &again).as_str(),
            ""
        );
        let _ = std::fs::remove_dir_all(&config);
    }

    struct SequenceModel {
        replies: Mutex<std::collections::VecDeque<String>>,
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl SequenceModel {
        fn new(replies: Vec<&str>) -> Arc<Self> {
            Arc::new(Self {
                replies: Mutex::new(replies.into_iter().map(String::from).collect()),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn call_count(&self) -> usize {
            self.requests.lock().expect("requests").len()
        }
    }

    impl ModelClient for SequenceModel {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.requests.lock().expect("requests").push(req.clone());
            let reply = self
                .replies
                .lock()
                .expect("replies")
                .pop_front()
                .unwrap_or_default();
            if !reply.is_empty() {
                sink(StreamEvent::TextDelta(reply.clone()));
            }
            Ok(TurnOutput {
                text: reply,
                ..TurnOutput::default()
            })
        }
    }

    fn run_sequence_turn(
        id: &str,
        config: &Path,
        workspace: &Path,
        model: Arc<SequenceModel>,
        text: &str,
        suggestions: bool,
    ) -> Vec<crate::agent::UiEvent> {
        let session = Session::spawn_with(id, config.to_path_buf(), no_desktop);
        let route = Route {
            client: model,
            auth_kind: AuthKind::ApiKey,
            workspace: workspace.to_path_buf(),
            mode: PermMode::Auto,
            desktop: false,
            session: SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions,
            lead: false,
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        assert_eq!(
            session.prompt(
                text,
                Vec::new(),
                route,
                Box::new(move |event| sink.lock().expect("events").push(event)),
            ),
            Ok("end_turn".to_string())
        );
        events.lock().expect("events").clone()
    }

    fn collect_text(events: &[crate::agent::UiEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                crate::agent::UiEvent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn done_reply(events: &[crate::agent::UiEvent]) -> Vec<String> {
        events
            .iter()
            .rev()
            .find_map(|event| match event {
                crate::agent::UiEvent::Done { reply, .. } => reply.clone(),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn suggestion_labels(events: &[crate::agent::UiEvent]) -> Vec<String> {
        events
            .iter()
            .find_map(|event| match event {
                crate::agent::UiEvent::Suggestions { items } => {
                    Some(items.iter().map(|c| c.label.clone()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn valid_replies_with_no_empty_malformed_or_disabled_chips_show_and_save_once() {
        let (config, workspace) = (
            temp_dir("chips-variants-cfg"),
            temp_dir("chips-variants-ws"),
        );
        let ask = "how do I set up the backup drive?";

        // No chips block.
        let id_none = "shell-history-chips-none";
        let m_none = SequenceModel::new(vec!["Plug it in, then pick it in Settings."]);
        let ev_none =
            run_sequence_turn(id_none, &config, &workspace, Arc::clone(&m_none), ask, true);
        assert_eq!(m_none.call_count(), 1);
        assert_eq!(
            collect_text(&ev_none),
            "Plug it in, then pick it in Settings."
        );
        assert_eq!(
            done_reply(&ev_none),
            vec!["Plug it in, then pick it in Settings."]
        );
        let loaded_none = load(&config, id_none, LOAD_CAP).expect("load none").lines;
        assert_eq!(
            loaded_none.last(),
            Some(&msg(
                "m-1",
                Role::Assistant,
                "Plug it in, then pick it in Settings."
            ))
        );

        // Empty <chips> block.
        let id_empty = "shell-history-chips-empty";
        let m_empty = SequenceModel::new(vec![
            "Plug it in, then pick it in Settings.\n<chips>\n</chips>",
        ]);
        let ev_empty = run_sequence_turn(
            id_empty,
            &config,
            &workspace,
            Arc::clone(&m_empty),
            ask,
            true,
        );
        assert_eq!(m_empty.call_count(), 1);
        let shown_empty = collect_text(&ev_empty);
        assert!(!shown_empty.contains("<chips>"));
        assert!(shown_empty.contains("Plug it in, then pick it in Settings."));
        assert_eq!(
            shown_empty
                .matches("Plug it in, then pick it in Settings.")
                .count(),
            1
        );
        let loaded_empty = load(&config, id_empty, LOAD_CAP).expect("load empty").lines;
        let saved_empty = loaded_empty.last().expect("saved empty");
        assert!(!saved_empty.text.contains("<chips>"));
        assert_eq!(
            saved_empty
                .text
                .matches("Plug it in, then pick it in Settings.")
                .count(),
            1
        );
        assert!(!suggestion_labels(&ev_empty)
            .iter()
            .any(|l| l == "Explain step two" || l == "See automations"));

        // Malformed/unclosed <chips> block: VisibleReplyFilter drops unclosed
        // `<chips>` blocks before display/save, and no raw markup leaks.
        let id_mal = "shell-history-chips-malformed";
        let m_mal = SequenceModel::new(vec![
            "Plug it in, then pick it in Settings.\n<chips>\nask|Check the backup schedule regularly|Check schedule",
        ]);
        let ev_mal = run_sequence_turn(id_mal, &config, &workspace, Arc::clone(&m_mal), ask, true);
        assert_eq!(m_mal.call_count(), 1);
        let shown_mal = collect_text(&ev_mal);
        assert_eq!(shown_mal, "Plug it in, then pick it in Settings.\n");
        assert!(!shown_mal.contains("<chips>"));
        assert!(!suggestion_labels(&ev_mal)
            .iter()
            .any(|l| l.contains("<chips>")));
        let loaded_mal = load(&config, id_mal, LOAD_CAP)
            .expect("load malformed")
            .lines;
        assert_eq!(
            loaded_mal.last(),
            Some(&msg(
                "m-1",
                Role::Assistant,
                "Plug it in, then pick it in Settings."
            ))
        );

        // Chips disabled (suggestions: false).
        let id_off = "shell-history-chips-off";
        let m_off = SequenceModel::new(vec![
            "Plug it in, then pick it in Settings.\n<chips>\nask|Explain the second step in more detail|Explain step two\n</chips>",
        ]);
        let ev_off = run_sequence_turn(id_off, &config, &workspace, Arc::clone(&m_off), ask, false);
        assert_eq!(m_off.call_count(), 1);
        assert_eq!(
            collect_text(&ev_off),
            "Plug it in, then pick it in Settings.\n"
        );
        assert!(
            !ev_off
                .iter()
                .any(|e| matches!(e, crate::agent::UiEvent::Suggestions { .. })),
            "no suggestions event when disabled: {ev_off:?}"
        );
        let loaded_off = load(&config, id_off, LOAD_CAP).expect("load off").lines;
        assert_eq!(
            loaded_off.last(),
            Some(&msg(
                "m-1",
                Role::Assistant,
                "Plug it in, then pick it in Settings.\n"
            ))
        );
    }

    #[test]
    fn real_context_echo_with_chips_retries_and_drops_discarded_draft_and_chips() {
        let (config, workspace) = (temp_dir("echo-chips-cfg"), temp_dir("echo-chips-ws"));
        let ask = "how do I set up the backup drive?";
        let echo_prefix = "I see what you've laid out regarding your environment. \
            You prefer PowerShell, Windows Updates and System File Checker.";

        // Subcase A: retry succeeds with chips -> discarded draft and its
        // otherwise-valid chip are dropped.
        let id_a = "shell-history-echo-retry-ok";
        let m_a = SequenceModel::new(vec![
            &format!(
                "{echo_prefix}\n<chips>\nask|Explain Windows Update error codes|Discard chip\n</chips>"
            ),
            "Here is how to mount the backup drive.\n<chips>\nask|Explain how to format the backup drive safely|Explain format\n</chips>",
        ]);
        let ev_a = run_sequence_turn(id_a, &config, &workspace, Arc::clone(&m_a), ask, true);
        assert_eq!(m_a.call_count(), 2);
        assert!(ev_a
            .iter()
            .any(|e| matches!(e, crate::agent::UiEvent::DraftDropped)));
        assert_eq!(
            done_reply(&ev_a),
            vec!["Here is how to mount the backup drive.\n"]
        );
        let labels_a = suggestion_labels(&ev_a);
        assert!(
            labels_a.iter().any(|l| l == "Explain format"),
            "{labels_a:?}"
        );
        assert!(
            !labels_a.iter().any(|l| l == "Discard chip"),
            "{labels_a:?}"
        );
        let lines_a = load(&config, id_a, LOAD_CAP).expect("load a").lines;
        let assistant_a: Vec<_> = lines_a
            .iter()
            .filter(|l| l.role == Role::Assistant)
            .collect();
        assert_eq!(assistant_a.len(), 1, "{assistant_a:?}");
        assert_eq!(
            assistant_a[0].text,
            "Here is how to mount the backup drive.\n"
        );
        let saved_a = crate::chips::follow_ups(&config, id_a, 1).expect("saved follow-ups a");
        assert!(saved_a.chips.iter().any(|c| c.label == "Explain format"));
        assert!(!saved_a.chips.iter().any(|c| c.label == "Discard chip"));

        // Subcase B: retry repeats echo with chips, including an unclosed <chips> block
        // on attempt 1 -> fallback shows once (never swallowed) and no discarded chips leak.
        let id_b = "shell-history-echo-retry-fail";
        let m_b = SequenceModel::new(vec![
            &format!("{echo_prefix}\n<chips>\nask|Explain Windows Update error codes|Discard chip"),
            &format!(
                "{echo_prefix}\n<chips>\nask|Explain System File Checker flags|Second discard\n</chips>"
            ),
        ]);
        let ev_b = run_sequence_turn(id_b, &config, &workspace, Arc::clone(&m_b), ask, true);
        assert_eq!(m_b.call_count(), 2);
        assert_eq!(
            ev_b.iter()
                .filter(|e| matches!(e, crate::agent::UiEvent::DraftDropped))
                .count(),
            2
        );
        let final_b = done_reply(&ev_b);
        assert_eq!(final_b.len(), 1, "{final_b:?}");
        assert!(final_b[0].contains("couldn't put together a direct answer"));
        assert!(!final_b[0].contains("laid out regarding"));
        assert!(!final_b[0].contains("<chips>"));
        let labels_b = suggestion_labels(&ev_b);
        assert!(
            !labels_b
                .iter()
                .any(|l| l == "Discard chip" || l == "Second discard"),
            "{labels_b:?}"
        );
        let lines_b = load(&config, id_b, LOAD_CAP).expect("load b").lines;
        let assistant_b: Vec<_> = lines_b
            .iter()
            .filter(|l| l.role == Role::Assistant)
            .collect();
        assert_eq!(assistant_b.len(), 1, "{assistant_b:?}");
        assert_eq!(assistant_b[0].text, final_b[0]);
        if let Some(saved_b) = crate::chips::follow_ups(&config, id_b, 1) {
            assert!(!saved_b
                .chips
                .iter()
                .any(|c| c.label == "Discard chip" || c.label == "Second discard"));
        }

        // Subcase C: real echo WITHOUT chips, retry repeats -> fallback shows and saves once.
        let id_c = "shell-history-echo-no-chips";
        let m_c = SequenceModel::new(vec![echo_prefix, echo_prefix]);
        let ev_c = run_sequence_turn(id_c, &config, &workspace, Arc::clone(&m_c), ask, true);
        assert_eq!(m_c.call_count(), 2);
        assert_eq!(
            ev_c.iter()
                .filter(|e| matches!(e, crate::agent::UiEvent::DraftDropped))
                .count(),
            2
        );
        let final_c = done_reply(&ev_c);
        assert_eq!(final_c.len(), 1, "{final_c:?}");
        assert!(final_c[0].contains("couldn't put together a direct answer"));
        assert!(!final_c[0].contains("laid out regarding"));
        let lines_c = load(&config, id_c, LOAD_CAP).expect("load c").lines;
        let assistant_c: Vec<_> = lines_c
            .iter()
            .filter(|l| l.role == Role::Assistant)
            .collect();
        assert_eq!(assistant_c.len(), 1, "{assistant_c:?}");
        assert_eq!(assistant_c[0].text, final_c[0]);
    }
}
