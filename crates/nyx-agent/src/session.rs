//! Native session store. One append-only JSONL file per session under the GrokHub data dir.
//!
//! The first line is a header (`id`, `title`, `created`, `cwd`, `model`, `engine: "native"`).
//! Later lines are user and assistant messages, function calls, their outputs, and per-turn usage.
//! A turn's lines are written and synced together. A torn last line is dropped and the file rewritten. Resume
//! rebuilds the Responses `input` from the kept lines.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use nyx_core::chat_meta::{ReactionEntry, ReactionRow, ReplyRef};
use nyx_core::cli_history::GrokSession;
use nyx_core::wire::{Thought, ThoughtSource};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{CancelToken, ContentPart, InputItem, Usage};

const ENGINE: &str = "native";

/// Where a session's title came from (`Derived < LocalModel < User`).
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TitleProvenance {
    #[default]
    Derived,
    LocalModel,
    User,
}

/// A session file's first line: what a list of chats shows, read without
/// the turns ([`list_session_heads`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHead {
    pub id: String,
    pub title: String,
    pub created: u64,
    pub cwd: String,
    pub model: String,
    pub renamed: bool,
    pub title_provenance: TitleProvenance,
    /// Parent session id when this chat was forked. Empty otherwise.
    /// Desktop `/bg` and `/send` start a fresh session; this field remains for
    /// older forked files and for `delete_forks_of` / tests.
    pub forked_from: String,
}

/// Session line type of an xAI compaction item ([`InputItem::ServerCompaction`]).
const SERVER_COMPACTION_RECORD: &str = "server_compaction";

/// Session line type of an xAI sealed reasoning item ([`InputItem::Reasoning`]).
const REASONING_RECORD: &str = "reasoning_item";

/// What a transcript shows where xAI folded the earlier turns.
pub const COMPACTED_NOTE: &str = "Earlier conversation compacted";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Record {
    Item(InputItem),
    Usage {
        usage: Usage,
        meter: String,
        /// Unix ms the turn this line closes was saved. Lines written before
        /// turns carried a time, and side-call usage, have none.
        at: Option<u64>,
    },
    /// Rebuilds the *model* context from `items`. The person's visible
    /// transcript keeps every earlier saved line; only the turn's own
    /// items (see `own`) that were never saved on their own lines are
    /// recovered for display.
    Compaction {
        items: Vec<InputItem>,
        /// How many of the last items are the own items of a turn that
        /// compacted as it ran: they were never saved on their own lines.
        own: usize,
        /// Asks and replies of that turn the compaction folded away, which
        /// no line holds either.
        folded: usize,
    },
    /// The model's thinking, shown above the reply: saved for the chat view
    /// only, never sent back to the model. It sits where it was shown,
    /// before the item after it. The thoughts of a turn that compacted as it
    /// ran sit just before that compaction and show before the turn's own
    /// items.
    Thought(Thought),
    /// Emoji reaction event on a message (`removed = true` removes that emoji).
    Reaction {
        entry: ReactionEntry,
        removed: bool,
    },
    /// Inline quoted reply link on a user message (local metadata only).
    ReplyLink {
        message_id: String,
        reply_to_id: String,
        reply_to_role: String,
        reply_to_text: String,
    },
    /// Producing model and route for an assistant message id (local metadata only).
    TurnRoute {
        message_id: String,
        origin: TurnOrigin,
    },
    /// A plain-chat turn is in flight: items after the last usage belong to it
    /// until a later usage (or compaction+usage) closes it. Survives a crash;
    /// on reopen with no live run the transcript shows [`INTERRUPTED_HERE`].
    TurnOpen {
        at: u64,
    },
    /// A background run's result was saved with this record, in the same atomic replacement.
    BackgroundDelivery(String),
    /// Ids of saved tool calls that failed: the output's text alone doesn't
    /// say. For the chat view only, after the turn it is about.
    FailedCalls(Vec<String>),
}

/// What produced an assistant message: ids only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnOrigin {
    pub model: String,
    /// `provider/class`, e.g. `xai/chat:default`.
    pub route: String,
    /// The ask's task type, when the router's learner saw the turn.
    pub kind: Option<String>,
    /// The learner's `model@effort` arm for the turn.
    pub arm: Option<String>,
}

/// One thought of a turn as it streamed, with how many of the turn's tool
/// calls and runs of reply text had started before it: it is saved before
/// the next call or reply text after those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnThought {
    pub calls: usize,
    pub texts: usize,
    pub thought: Thought,
}

/// A turn's tool calls and runs of reply text counted as its events stream,
/// and its thoughts with how many of each came before them. The last run of
/// text stays at hand: a dropped draft leaves the reply and is kept as a
/// thought where it streamed, as the chat shows it.
#[derive(Debug, Default)]
pub(crate) struct ThoughtMarks {
    calls: HashSet<String>,
    texts: usize,
    in_text: bool,
    run: Option<TextRun>,
    /// A draft just became a thought: new thinking starts its own.
    sealed: bool,
    pub(crate) thoughts: Vec<TurnThought>,
    /// Ids of the calls that ended in a failure, for [`note_failed_calls`].
    pub(crate) failed: Vec<String>,
}

#[derive(Debug)]
struct TextRun {
    /// `thoughts.len()`, calls and runs of text before the run started.
    at: usize,
    calls: usize,
    texts: usize,
    text: String,
}

impl ThoughtMarks {
    /// Reply text; true when it starts a new run.
    pub(crate) fn text(&mut self, delta: &str) -> bool {
        let fresh = !self.in_text;
        if fresh {
            self.run = Some(TextRun {
                at: self.thoughts.len(),
                calls: self.calls.len(),
                texts: self.texts,
                text: String::new(),
            });
            self.texts += 1;
            self.in_text = true;
        }
        if let Some(run) = &mut self.run {
            run.text.push_str(delta);
        }
        fresh
    }

    pub(crate) fn thought(&mut self, delta: &Thought) {
        self.in_text = false;
        let (calls, texts) = (self.calls.len(), self.texts);
        match self.thoughts.last_mut() {
            Some(last)
                if !self.sealed
                    && (last.calls, last.texts, last.thought.source)
                        == (calls, texts, delta.source) =>
            {
                last.thought.text.push_str(&delta.text)
            }
            _ => self.thoughts.push(TurnThought {
                calls,
                texts,
                thought: delta.clone(),
            }),
        }
        self.sealed = false;
    }

    /// A tool card; true the first time its id shows.
    pub(crate) fn tool(&mut self, id: &str, status: &str) -> bool {
        self.in_text = false;
        if status == "failed" && !self.failed.iter().any(|f| f == id) {
            self.failed.push(id.to_string());
        }
        self.calls.insert(id.to_string())
    }

    /// A model step ended: the next reply text is a new run.
    pub(crate) fn end_step(&mut self) {
        self.in_text = false;
    }

    /// The last run of text left the reply: it no longer counts as one,
    /// and its words are kept as a thought where the run started.
    pub(crate) fn draft_dropped(&mut self) {
        self.in_text = false;
        self.sealed = true;
        let Some(run) = self.run.take() else { return };
        self.texts = self.texts.saturating_sub(1);
        let at = run.at.min(self.thoughts.len());
        for later in &mut self.thoughts[at..] {
            later.texts = later.texts.saturating_sub(1);
        }
        if !run.text.trim().is_empty() {
            self.thoughts.insert(
                at,
                TurnThought {
                    calls: run.calls,
                    texts: run.texts,
                    thought: run.text.into(),
                },
            );
        }
    }

    /// Counts one loop event.
    pub(crate) fn note(&mut self, event: &crate::LoopEvent) {
        match event {
            crate::LoopEvent::Text(delta) => {
                self.text(delta);
            }
            crate::LoopEvent::Thought(delta) => self.thought(delta),
            crate::LoopEvent::Tool { id, .. } => {
                self.tool(id, "");
            }
            crate::LoopEvent::DraftDropped => self.draft_dropped(),
            crate::LoopEvent::TextReplace { text, .. } => {
                if let Some(run) = &mut self.run {
                    run.text = text.clone();
                }
            }
            crate::LoopEvent::Meter { .. } => self.end_step(),
            _ => {}
        }
    }
}

/// Whether a saved item counts as a tool call or as a run of reply text.
/// A discarded draft's stub is neither: its run left the reply.
fn counted(item: &InputItem) -> (bool, bool) {
    match item {
        InputItem::FunctionCall { .. } => (true, false),
        InputItem::Message { role, content } if role == "assistant" => (
            false,
            !nyx_core::is_discarded_attempt_text(&message_text(content)),
        ),
        _ => (false, false),
    }
}

/// How many of `thoughts`, in order, [`with_thoughts`] places among `items`.
fn thoughts_placed(items: &[InputItem], thoughts: &[TurnThought]) -> usize {
    let (mut calls, mut texts, mut placed) = (0, 0, 0);
    for item in items {
        let (call, text) = counted(item);
        if call || text {
            while thoughts
                .get(placed)
                .is_some_and(|t| t.calls <= calls && t.texts <= texts)
            {
                placed += 1;
            }
        }
        calls += usize::from(call);
        texts += usize::from(text);
    }
    placed
}

/// The thoughts that go after `saved`, a turn's items already written, with
/// their counts taken past those items, so a save of the rest places each
/// where it streamed. The thoughts placed among `saved` were written with it.
pub(crate) fn thoughts_after(saved: &[InputItem], thoughts: &[TurnThought]) -> Vec<TurnThought> {
    let (mut calls, mut texts) = (0, 0);
    for item in saved {
        let (call, text) = counted(item);
        calls += usize::from(call);
        texts += usize::from(text);
    }
    thoughts[thoughts_placed(saved, thoughts)..]
        .iter()
        .map(|t| TurnThought {
            calls: t.calls.saturating_sub(calls),
            texts: t.texts.saturating_sub(texts),
            thought: t.thought.clone(),
        })
        .collect()
}

/// The thoughts a mid-turn save of `turn[saved..]` writes: those placed among
/// it, counted past `turn[..saved]`.
pub(crate) fn thoughts_between(
    turn: &[InputItem],
    saved: usize,
    thoughts: &[TurnThought],
) -> Vec<TurnThought> {
    let upto = thoughts_placed(turn, thoughts);
    thoughts_after(&turn[..saved.min(turn.len())], &thoughts[..upto])
}

/// Session line type of a saved thought ([`Record::Thought`]).
const THOUGHT_RECORD: &str = "thought";
const REACTION_RECORD: &str = "reaction";
const REPLY_LINK_RECORD: &str = "reply_link";
const TURN_ROUTE_RECORD: &str = "turn_route";
const TURN_OPEN_RECORD: &str = "turn_open";
const BACKGROUND_DELIVERY_RECORD: &str = "background_delivery";
const FAILED_CALLS_RECORD: &str = "failed_calls";

/// Shown in the chat when a turn was mid-save and the process died.
pub const INTERRUPTED_HERE: &str = "Interrupted here";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub created: u64,
    pub cwd: String,
    pub model: String,
    pub renamed: bool,
    pub title_provenance: TitleProvenance,
    pub usage: Usage,
    pub meter: String,
    /// The session this one was forked from. Empty when it wasn't.
    pub forked_from: String,
    records: Vec<Record>,
}

impl SessionInfo {
    /// Responses `input` rebuilt from the file. Usage lines are not model input.
    /// A compaction marker drops every item before it.
    pub fn input(&self) -> Vec<InputItem> {
        replay_items(&self.records)
    }

    /// Tokens the live context holds and the window it fills: this
    /// computer's while the chat runs here, else that of the model that
    /// answered last.
    pub fn context_fill(&self, config_dir: &Path) -> (u64, u64) {
        let input = self.input();
        let model = self
            .records
            .iter()
            .rev()
            .find_map(|record| match record {
                // Kept across a compaction, which `turn_routes` clears at.
                Record::TurnRoute { origin, .. } if !origin.model.is_empty() => {
                    Some(origin.model.as_str())
                }
                _ => None,
            })
            .unwrap_or(self.model.as_str());
        let window = model_window(config_dir, model);
        match crate::local_harness::window::current(&self.id, window) {
            Some(device) => (device.used(&input), device.tokens),
            None => (crate::compact::estimate_input_tokens(&input), window),
        }
    }
}

/// `model`'s context window: as listed, else as its profile, the free list
/// or the built-in profiles give it.
fn model_window(config_dir: &Path, model: &str) -> u64 {
    use nyx_core::model_registry::{builtin, free_roster};
    let model = model.trim();
    if model.is_empty() {
        return crate::models::context_length_for(model, &[]);
    }
    let known = |len: &u64| *len > 0;
    let (registry, profiles) = crate::route::live::snapshot(config_dir);
    registry
        .get(model)
        .and_then(|r| r.meta.context_length)
        .filter(known)
        .or_else(|| {
            profiles
                .get(model)
                .and_then(|p| p.metadata.context_length)
                .filter(known)
        })
        .or_else(|| {
            let wire = model.strip_prefix("openrouter/").unwrap_or(model);
            free_roster::is_free_wire(wire)
                .then(|| free_roster::load(config_dir).get(wire)?.context)
                .flatten()
                .filter(known)
        })
        .or_else(|| builtin::get(model).and_then(|p| p.context).filter(known))
        .unwrap_or_else(|| crate::models::context_length_for(model, &[]))
}

/// One History row. CLI rows are read-only copies of `discover_session_files_in`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub id: String,
    pub title: String,
    pub path: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub read_only: bool,
    pub native: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_in_usd_ticks: i64,
    pub meter: String,
}

struct LiveRun {
    cancel: CancelToken,
    stamp: u64,
    on_stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// Drops the registry entry when the native run ends. Drop does not cancel.
pub struct RunGuard {
    id: String,
    stamp: u64,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        let mut map = runs().lock().unwrap_or_else(|err| err.into_inner());
        if map
            .get(&self.id)
            .is_some_and(|live| live.stamp == self.stamp)
        {
            map.remove(&self.id);
        }
    }
}

fn runs() -> &'static Mutex<std::collections::HashMap<String, LiveRun>> {
    static RUNS: OnceLock<Mutex<std::collections::HashMap<String, LiveRun>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn tombs() -> &'static Mutex<HashSet<String>> {
    static TOMBS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    TOMBS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Run `f` holding the shared per-session lock (in-process mutex + cross-process
/// `<session>.jsonl.lock` file lock) shared with mesh sync merges. Never hold
/// across network I/O.
fn with_session_lock<R>(id: &str, f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    nyx_core::mesh_chat::with_session_lock(&crate::perm::config_dir(), id, f)
}

#[derive(Debug, Clone)]
struct ActiveTurnStamp {
    turn_id: String,
    next_seq: u32,
}

fn active_turns() -> &'static Mutex<HashMap<String, ActiveTurnStamp>> {
    static TURNS: OnceLock<Mutex<HashMap<String, ActiveTurnStamp>>> = OnceLock::new();
    TURNS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Obtain `(turn_id, start_seq)` for a turn batch. When `open` is true, starts
/// a fresh turn stamp. When `close` is true, removes the active turn stamp so
/// the next turn gets a fresh ID. Never recomputes IDs for lines already written.
fn reserve_turn_stamp(id: &str, open: bool, close: bool, count: u32) -> (String, u32) {
    let mut map = active_turns().lock().unwrap_or_else(|e| e.into_inner());
    let entry = if open {
        let fresh = ActiveTurnStamp {
            turn_id: nyx_core::mesh_chat::new_sync_turn_id(),
            next_seq: 0,
        };
        map.insert(id.to_string(), fresh.clone());
        fresh
    } else if let Some(existing) = map.get(id).cloned() {
        existing
    } else {
        let fresh = ActiveTurnStamp {
            turn_id: nyx_core::mesh_chat::new_sync_turn_id(),
            next_seq: 0,
        };
        if !close {
            map.insert(id.to_string(), fresh.clone());
        }
        fresh
    };
    if close {
        map.remove(id);
    } else {
        map.insert(
            id.to_string(),
            ActiveTurnStamp {
                turn_id: entry.turn_id.clone(),
                next_seq: entry.next_seq.saturating_add(count),
            },
        );
    }
    (entry.turn_id, entry.next_seq)
}

fn stamp_values_for_turn(id: &str, values: &mut [Value], open: bool, close: bool, ts_ms: u64) {
    if values.is_empty() {
        if close {
            active_turns()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
        }
        return;
    }
    let non_open_count = values
        .iter()
        .filter(|v| v.get("type").and_then(Value::as_str) != Some(TURN_OPEN_RECORD))
        .count() as u32;
    let (turn_id, mut seq) = reserve_turn_stamp(id, open, close, non_open_count);
    for val in values.iter_mut() {
        if val.get("type").and_then(Value::as_str) == Some(TURN_OPEN_RECORD) {
            continue;
        }
        nyx_core::mesh_chat::stamp_record_value(val, &turn_id, seq, ts_ms);
        seq = seq.saturating_add(1);
    }
}

fn drain_pending_after_close(id: &str) {
    if nyx_core::mesh_chat::drain_pending_merges_for_session(&crate::perm::config_dir(), id, false)
        .unwrap_or(false)
    {
        bump_history();
    }
}

fn next_stamp() -> u64 {
    static STAMP: AtomicU64 = AtomicU64::new(1);
    STAMP.fetch_add(1, Ordering::Relaxed)
}

fn history_gen() -> &'static AtomicU64 {
    static GEN: AtomicU64 = AtomicU64::new(1);
    &GEN
}

/// Bumps when a native session is written, renamed, forked, or deleted.
pub fn history_generation() -> u64 {
    history_gen().load(Ordering::Relaxed)
}

/// Notify listeners that session files changed outside `session.rs` (for example, mesh sync).
pub fn notify_history_changed() {
    history_gen().fetch_add(1, Ordering::Relaxed);
}

fn bump_history() {
    notify_history_changed();
    nyx_core::sync_signal::local_write();
}

fn memory_docs_gen() -> &'static AtomicU64 {
    static GEN: AtomicU64 = AtomicU64::new(1);
    &GEN
}

type MemoryDocsChangeHook = std::sync::Arc<dyn Fn() + Send + Sync>;

fn memory_docs_hook() -> &'static Mutex<Option<MemoryDocsChangeHook>> {
    static HOOK: OnceLock<Mutex<Option<MemoryDocsChangeHook>>> = OnceLock::new();
    HOOK.get_or_init(|| Mutex::new(None))
}

/// Bumps when `SOUL.md` or `USER.md` changes via mesh sync.
pub fn memory_docs_generation() -> u64 {
    memory_docs_gen().load(Ordering::Relaxed)
}

/// Register a callback fired when synced memory docs change on disk.
pub fn set_memory_docs_change_hook(cb: MemoryDocsChangeHook) {
    *memory_docs_hook().lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
}

/// Notify UI views and caches that `SOUL.md` or `USER.md` changed via mesh sync.
pub fn notify_memory_docs_changed() {
    memory_docs_gen().fetch_add(1, Ordering::Relaxed);
    let cb = memory_docs_hook()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = cb {
        cb();
    }
}

fn tombstoned(id: &str) -> bool {
    tombs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains(id)
}

fn tombstone(id: &str) {
    tombs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(id.to_string());
}

fn replying() -> &'static Mutex<std::collections::HashMap<String, usize>> {
    static REPLYING: OnceLock<Mutex<std::collections::HashMap<String, usize>>> = OnceLock::new();
    REPLYING.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Held while the agent loop writes a chat's reply ([`mark_replying`]).
pub(crate) struct ReplyGuard {
    id: String,
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        let mut map = replying().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(count) = map.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.id);
            }
        }
    }
}

/// A reply of chat `id` is running in the agent loop, whichever engine
/// started it: [`forget_message`] refuses until the guard drops.
pub(crate) fn mark_replying(id: &str) -> ReplyGuard {
    *replying()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .entry(id.to_string())
        .or_insert(0) += 1;
    ReplyGuard { id: id.to_string() }
}

/// Register a running native session. [`delete_session`] cancels it before the file goes away.
pub fn attach_run(id: &str, cancel: CancelToken) -> Option<RunGuard> {
    attach_run_with_hook(id, cancel, None)
}

fn attach_run_with_hook(
    id: &str,
    cancel: CancelToken,
    on_stop: Option<Box<dyn FnOnce() + Send>>,
) -> Option<RunGuard> {
    let id = safe_id(id).ok()?.to_string();
    crate::session_title::cancel_upgrade(&id);
    let stamp = next_stamp();
    runs().lock().unwrap_or_else(|err| err.into_inner()).insert(
        id.clone(),
        LiveRun {
            cancel,
            stamp,
            on_stop: Mutex::new(on_stop),
        },
    );
    Some(RunGuard { id, stamp })
}

fn stop_run(id: &str) {
    // Tasks and any linked child engines first, then this run's cancel hook.
    // The hook still runs before `delete_session` removes the file.
    crate::tasks::halt_tree(id);
    cancel_token(id);
}

/// Cancel the run registered for `id`. Does not walk linked child engines.
pub(crate) fn cancel_token(id: &str) {
    crate::mcp::cancel_open_tasks(id);
    let live = runs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(id);
    let Some(live) = live else {
        return;
    };
    live.cancel.cancel();
    let hook = {
        let mut slot = live.on_stop.lock().unwrap_or_else(|err| err.into_inner());
        slot.take()
    };
    if let Some(hook) = hook {
        hook();
    }
}

/// Stop one native session's stream and its background tasks. Not linked children.
pub fn cancel_session(id: &str) {
    let Ok(id) = safe_id(id) else {
        return;
    };
    crate::tasks::halt_session(id);
    crate::tools::lsp::shutdown_session(id);
    cancel_token(id);
}

pub fn sessions_dir() -> PathBuf {
    crate::perm::config_dir().join("sessions")
}

/// `sessions/<id>/media`: files the native media tools download for this session.
/// Removed with the session.
pub fn media_dir(id: &str) -> Result<PathBuf, String> {
    let id = safe_id(id)?;
    Ok(sessions_dir().join(id).join("media"))
}

pub fn session_file(id: &str) -> Result<PathBuf, String> {
    let id = safe_id(id)?;
    Ok(sessions_dir().join(format!("{id}.jsonl")))
}

fn safe_id(id: &str) -> Result<&str, String> {
    let id = id.trim();
    if id.is_empty()
        || id.len() > 200
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0')
        || id.starts_with('.')
        || id.ends_with('.')
    {
        return Err("bad session id".into());
    }
    Ok(id)
}

/// Instant deterministic chat title, stripped of wrappers and conversational
/// filler prefixes, capped at 52 characters on a clean boundary, and neutered
/// to `"Chat"` on Tier A/B or third-person text. No model call.
pub fn local_title(text: &str) -> String {
    crate::session_title::deterministic_title(text)
}

/// A cost in xAI ticks as dollars. A tick is 1e-10 USD (docs.x.ai cost
/// tracking), so whole cents show two places and smaller amounts keep two
/// significant digits, down to one tick.
pub fn format_cost_ticks(ticks: i64) -> String {
    const TICKS_PER_USD: u64 = 10_000_000_000;
    let sign = if ticks < 0 { "-" } else { "" };
    let ticks = ticks.unsigned_abs();
    let whole = ticks / TICKS_PER_USD;
    let frac = ticks % TICKS_PER_USD;
    // Ten places is one tick. Keep two places, or two significant digits when
    // the amount is under a cent.
    let digits = format!("{frac:010}");
    let places = if whole > 0 {
        2
    } else {
        match digits.find(|c: char| c != '0') {
            Some(first) => (first + 2).clamp(2, 10),
            None => 2,
        }
    };
    let mut frac_s = digits[..places].to_string();
    while frac_s.len() > 2 && frac_s.ends_with('0') {
        frac_s.pop();
    }
    format!("{sign}${whole}.{frac_s}")
}

pub fn usage_label(input: u64, output: u64, reasoning: u64, cost: i64, meter: &str) -> String {
    if input == 0 && output == 0 && reasoning == 0 && cost == 0 && meter.is_empty() {
        return String::new();
    }
    let mut line = format!("{input} in · {output} out");
    if reasoning > 0 {
        line.push_str(&format!(" · {reasoning} think"));
    }
    if cost != 0 {
        line.push_str(" · ");
        line.push_str(&format_cost_ticks(cost));
    }
    if !meter.is_empty() {
        line.push_str(" · ");
        line.push_str(meter);
    }
    line
}

/// CLI rows stay in their original order and stay read-only. Native rows follow them.
/// A native id that collides with a CLI id does not replace that CLI row.
pub fn merge_history(cli: &[GrokSession], native: &[SessionInfo]) -> Vec<HistoryRow> {
    let mut rows = Vec::with_capacity(cli.len() + native.len());
    let mut seen = HashSet::new();
    for session in cli {
        seen.insert(session.id.clone());
        rows.push(HistoryRow {
            id: session.id.clone(),
            title: session.title.clone(),
            path: session.path.clone(),
            cwd: session.cwd.clone(),
            read_only: true,
            native: false,
            input_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cost_in_usd_ticks: 0,
            meter: String::new(),
        });
    }
    for session in native {
        if !seen.insert(session.id.clone()) {
            continue;
        }
        rows.push(HistoryRow {
            id: session.id.clone(),
            title: session.title.clone(),
            path: session_file(&session.id).ok(),
            cwd: {
                let cwd = session.cwd.trim();
                if cwd.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(cwd))
                }
            },
            read_only: false,
            native: true,
            input_tokens: session.usage.input_tokens,
            output_tokens: session.usage.output_tokens,
            reasoning_tokens: session.usage.reasoning_tokens,
            cost_in_usd_ticks: session.usage.cost_in_usd_ticks,
            meter: session.meter.clone(),
        });
    }
    rows
}

/// Every session file with its id (the file name), in no order.
fn session_files() -> Vec<(PathBuf, String)> {
    let Ok(entries) = fs::read_dir(sessions_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                return None;
            }
            let id = path.file_stem().and_then(|stem| stem.to_str())?.to_string();
            safe_id(&id).ok()?;
            Some((path, id))
        })
        .collect()
}

/// Every session in full, newest first. Reads every turn of every file: a
/// list that only shows titles takes [`list_session_heads`].
pub fn list_sessions() -> Vec<SessionInfo> {
    let mut found: Vec<SessionInfo> = session_files()
        .into_iter()
        .filter_map(|(path, id)| read_session(&path, &id, false).ok())
        .collect();
    found.sort_by(|a, b| b.created.cmp(&a.created).then(a.id.cmp(&b.id)));
    found
}

/// The same sessions as [`list_sessions`], in the same order, with only each
/// file's first line read: the chat lists ask for these on every open.
pub fn list_session_heads() -> Vec<SessionHead> {
    let mut found: Vec<SessionHead> = session_files()
        .into_iter()
        .filter_map(|(path, id)| read_head(&path, &id))
        .collect();
    found.sort_by(|a, b| b.created.cmp(&a.created).then(a.id.cmp(&b.id)));
    found
}

/// The header [`read_session`] would take: the first line that is not
/// blank. A file with nothing after it but an unended line has none, as
/// `split_kept_lines` drops that torn line.
fn read_head(path: &Path, fallback_id: &str) -> Option<SessionHead> {
    let mut reader = BufReader::new(fs::File::open(path).ok()?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 || line.pop() != Some(b'\n') {
            return None;
        }
        if !line.is_empty() {
            break;
        }
    }
    let value: Value = serde_json::from_str(&String::from_utf8_lossy(&line)).ok()?;
    parse_header(&value, fallback_id)
}

pub fn load_session(id: &str) -> Result<SessionInfo, String> {
    let id = safe_id(id)?.to_string();
    with_session_lock(&id, || load_locked(&id))
}

/// Create the originating chat when `/bg` is its first command, so the chat
/// can be reopened and a later deletion can be told apart from a new chat.
pub fn ensure_background_chat(id: &str, cwd: &str, model: &str, title: &str) -> Result<(), String> {
    let id = safe_id(id)?;
    if tombstoned(id) {
        return Err("This chat was deleted.".into());
    }
    touch(id, cwd, model)?;
    note_title(id, title)?;
    bump_history();
    Ok(())
}

/// What saving a background result did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundSave {
    Saved,
    AlreadySaved,
    ChatDeleted,
}

/// Save a background result into its chat at most once. The message and its
/// delivery key go into one write.
pub fn record_background_result(id: &str, key: &str, text: &str) -> Result<BackgroundSave, String> {
    let id = safe_id(id)?.to_string();
    let path = session_file(&id)?;
    let saved = with_session_lock(&id, || {
        if tombstoned(&id) || !path.is_file() {
            return Ok(BackgroundSave::ChatDeleted);
        }
        let info = load_locked(&id)?;
        if info
            .records
            .iter()
            .any(|r| matches!(r, Record::BackgroundDelivery(k) if k == key))
        {
            return Ok(BackgroundSave::AlreadySaved);
        }
        let item = InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(text.to_string())],
        };
        let now_ms = nyx_core::now_ms();
        let mut values = vec![
            record_json(&Record::Item(redact_reply(&id, &item))),
            usage_json(&Usage::default(), "", Some(now_ms)),
            record_json(&Record::BackgroundDelivery(key.to_string())),
        ];
        stamp_values_for_turn(&id, &mut values, true, true, now_ms);
        // Replace the whole file so a crash keeps either all three records or none.
        let mut bytes = fs::read(&path).map_err(|err| err.to_string())?;
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        for value in &values {
            push_line(&mut bytes, value)?;
        }
        let parent = path
            .parent()
            .ok_or_else(|| "session path has no parent".to_string())?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("session.jsonl");
        let tmp = parent.join(format!(".{name}.background.tmp"));
        let written = (|| -> std::io::Result<()> {
            match fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let permissions = fs::metadata(&path)?.permissions();
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp)?;
            file.write_all(&bytes)?;
            file.set_permissions(permissions)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        #[cfg(unix)]
        fs::File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(|err| err.to_string())?;
        bump_history();
        Ok(BackgroundSave::Saved)
    })?;
    if saved == BackgroundSave::Saved {
        drain_pending_after_close(&id);
    }
    Ok(saved)
}

/// [`load_session`] for a caller that holds [`file_lock`].
fn load_locked(id: &str) -> Result<SessionInfo, String> {
    let path = session_file(id)?;
    read_session(&path, safe_id(id)?, true)
}

/// KB-03: the session file is there and still reads, with at least one turn,
/// so a resume on the same model can continue it instead of starting fresh.
pub fn session_intact(id: &str) -> bool {
    load_session(id).is_ok_and(|info| !info.input().is_empty())
}

pub fn resume_input(id: &str) -> Result<Vec<InputItem>, String> {
    Ok(load_session(id)?.input())
}

/// Create the file if needed and append this turn in one write and one sync.
/// A session that was just deleted is not written back.
pub fn record_turn(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    usage: &Usage,
    meter: &str,
    user_text: &str,
) -> Result<(), String> {
    record_turn_with(id, cwd, model, items, &[], usage, meter, user_text)
}

/// [`record_turn`] with the turn's thoughts, each saved before the tool call
/// it came before (or before the reply's text), and the values held for the
/// chat ([`crate::held`]) redacted from the thoughts and the reply's text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_turn_with(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    thoughts: &[TurnThought],
    usage: &Usage,
    meter: &str,
    user_text: &str,
) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) {
        let _ = take_typed_ask(&id);
        remove_chat_files(&id)?;
        return Ok(());
    }
    touch(&id, cwd, model)?;
    // The turn's lines go out in one write and one sync: a sync per item cost
    // a 10-tool turn about two dozen fsyncs before Done.
    let now_ms = nyx_core::now_ms();
    let items = dedupe_assistant_progress(items);
    let mut values: Vec<Value> = with_thoughts(&id, &items, thoughts)
        .iter()
        .map(record_json)
        .chain([usage_json(usage, meter, Some(now_ms))])
        .collect();
    stamp_values_for_turn(&id, &mut values, false, true, now_ms);
    let mut lines = Vec::new();
    for value in &values {
        serde_json::to_writer(&mut lines, value).map_err(|err| err.to_string())?;
        lines.push(b'\n');
    }
    if tombstoned(&id) {
        let _ = take_typed_ask(&id);
        remove_chat_files(&id)?;
        return Ok(());
    }
    append_lines(&id, &lines)?;
    drain_pending_after_close(&id);
    if !tombstoned(&id) {
        if let Ok(info) = load_session(&id) {
            if user_ask_turn_count(&info) > 1 {
                crate::session_title::cancel_upgrade(&id);
            }
        }
        let _ = note_title(&id, user_text);
    }
    if tombstoned(&id) {
        let _ = take_typed_ask(&id);
        remove_chat_files(&id)?;
        return Ok(());
    }
    let _ = take_typed_ask(&id);
    bump_history();
    Ok(())
}

/// Save which of the turn's calls failed, after its items.
pub(crate) fn note_failed_calls(id: &str, failed: &[String]) -> Result<(), String> {
    if failed.is_empty() {
        return Ok(());
    }
    let id = safe_id(id)?;
    let now_ms = nyx_core::now_ms();
    let mut value = record_json(&Record::FailedCalls(failed.to_vec()));
    let turn_id = nyx_core::mesh_chat::new_sync_turn_id();
    nyx_core::mesh_chat::stamp_record_value(&mut value, &turn_id, 0, now_ms);
    let mut line = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    line.push(b'\n');
    append_lines(id, &line)
}

/// Close an open turn after cancellation, error, or crash recovery by appending
/// a zero-token `usage` record stamped with the open turn's `turn_id` and next
/// `seq`, preserving all earlier lines' IDs. Then drains any deferred merges.
/// Returns `Ok(true)` if an open turn was closed.
pub fn finalize_interrupted_turn(id: &str) -> Result<bool, String> {
    let id = safe_id(id)?.to_string();
    let closed = with_session_lock(&id, || {
        let path = session_file(&id)?;
        if tombstoned(&id) || !path.is_file() {
            return Ok(false);
        }
        let info = load_locked(&id)?;
        if !turn_is_open(&info) {
            return Ok(false);
        }
        let now_ms = nyx_core::now_ms();
        let mut val = usage_json(&Usage::default(), "", Some(now_ms));
        stamp_values_for_turn(&id, std::slice::from_mut(&mut val), false, true, now_ms);
        let mut line = serde_json::to_vec(&val).map_err(|err| err.to_string())?;
        line.push(b'\n');
        let mut file = OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(|err| err.to_string())?;
        file.write_all(&line).map_err(|err| err.to_string())?;
        file.flush().map_err(|err| err.to_string())?;
        let _ = file.sync_all();
        Ok(true)
    })?;
    if closed {
        drain_pending_after_close(&id);
        bump_history();
    }
    Ok(closed)
}

/// Append turn items mid-run without a usage line. When `open` is true, also
/// writes a [`Record::TurnOpen`] so a crash leaves a recoverable marker.
/// One write + one sync for the whole batch (no per-token sync).
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_turn_progress(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    thoughts: &[TurnThought],
    open: bool,
) -> Result<(), String> {
    if items.is_empty() && thoughts.is_empty() && !open {
        return Ok(());
    }
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) {
        return Ok(());
    }
    crate::session_title::cancel_upgrade(&id);
    touch(&id, cwd, model)?;
    let now_ms = nyx_core::now_ms();
    let items = dedupe_assistant_progress(items);
    let mut values: Vec<Value> = with_thoughts(&id, &items, thoughts)
        .iter()
        .map(record_json)
        .collect();
    stamp_values_for_turn(&id, &mut values, open, false, now_ms);
    if open {
        values.push(json!({
            "type": TURN_OPEN_RECORD,
            "at": now_ms,
        }));
    }
    let mut lines = Vec::new();
    for value in &values {
        serde_json::to_writer(&mut lines, value).map_err(|err| err.to_string())?;
        lines.push(b'\n');
    }
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    append_lines(&id, &lines)?;
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    bump_history();
    Ok(())
}

/// True while a run is registered, the agent loop is writing a reply, or a
/// task hub still holds the session.
pub(crate) fn session_busy(id: &str) -> bool {
    let running = runs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(id);
    let replying = replying()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(id);
    running || replying || crate::tasks::session_is_live(id)
}

/// A [`Record::TurnOpen`] sits after the last usage: the turn never closed.
pub fn turn_is_open(info: &SessionInfo) -> bool {
    has_open_turn(&info.records)
}

/// Open turn on disk and no live run: the chat shows [`INTERRUPTED_HERE`].
pub fn turn_was_interrupted(info: &SessionInfo) -> bool {
    has_open_turn(&info.records) && !session_busy(&info.id)
}

fn has_open_turn(records: &[Record]) -> bool {
    let mut open = false;
    for record in records {
        match record {
            Record::TurnOpen { .. } => open = true,
            Record::Usage { .. } => open = false,
            _ => {}
        }
    }
    open
}

/// Typed text for a tidied ask, so mid-turn saves keep what was typed.
fn typed_asks() -> &'static Mutex<std::collections::HashMap<String, (String, String)>> {
    static TYPED: OnceLock<Mutex<std::collections::HashMap<String, (String, String)>>> =
        OnceLock::new();
    TYPED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Remember that chat `id`'s mid-turn ask should be saved as `typed` even
/// though the model saw `sent`. Cleared when the turn's final save runs.
pub(crate) fn note_typed_ask(id: &str, typed: &str, sent: &str) {
    if typed == sent || id.is_empty() {
        return;
    }
    typed_asks()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(id.to_string(), (typed.to_string(), sent.to_string()));
}

/// Take and clear any typed-ask override for `id`.
pub(crate) fn take_typed_ask(id: &str) -> Option<(String, String)> {
    typed_asks()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(id)
}

/// Restore typed text onto a copy of mid-turn items when tidy ran.
pub(crate) fn with_typed_ask(id: &str, items: &[InputItem]) -> Vec<InputItem> {
    let mut out = items.to_vec();
    if let Some((typed, sent)) = typed_asks()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(id)
        .cloned()
    {
        crate::route::cleanup::restore_typed(&mut out, &sent, &typed);
    }
    out
}

/// Drop a second assistant message whose trimmed text matches the previous
/// assistant in the same batch, so a mid-run flush cannot save the same copy twice.
fn dedupe_assistant_progress(items: &[InputItem]) -> Vec<InputItem> {
    let mut out: Vec<InputItem> = Vec::with_capacity(items.len());
    for item in items {
        if let InputItem::Message { role, content } = item {
            if role == "assistant" {
                let text = message_text(content);
                if let Some(InputItem::Message {
                    role: prev_role,
                    content: prev,
                }) = out.last()
                {
                    if prev_role == "assistant" && message_text(prev).trim() == text.trim() {
                        out.pop();
                    }
                }
            }
        }
        out.push(item.clone());
    }
    out
}

/// A turn's items as saved: each thought goes before the first tool call or
/// reply text that came after it, or at the end. The reply's text and the
/// thoughts lose the values held for chat `id`.
fn with_thoughts(id: &str, items: &[InputItem], thoughts: &[TurnThought]) -> Vec<Record> {
    let mut out = Vec::with_capacity(items.len() + thoughts.len());
    let mut thoughts = thoughts.iter().peekable();
    let (mut calls, mut texts) = (0, 0);
    for item in items {
        let (call, text) = counted(item);
        if call || text {
            while let Some(thought) = thoughts.next_if(|t| t.calls <= calls && t.texts <= texts) {
                out.extend(thought_record(id, &thought.thought));
            }
        }
        calls += usize::from(call);
        texts += usize::from(text);
        out.push(Record::Item(redact_reply(id, item)));
    }
    for thought in thoughts {
        out.extend(thought_record(id, &thought.thought));
    }
    out
}

fn thought_record(id: &str, thought: &Thought) -> Option<Record> {
    let thought = Thought {
        text: crate::held::redact(id, &thought.text),
        source: thought.source,
    };
    (!thought.is_blank()).then_some(Record::Thought(thought))
}

/// An assistant message, a tool call's arguments and a tool's output with
/// the values held for chat `id` redacted; any other item as it is.
fn redact_reply(id: &str, item: &InputItem) -> InputItem {
    match item {
        InputItem::Message { role, content } if role == "assistant" => InputItem::Message {
            role: role.clone(),
            content: content
                .iter()
                .map(|part| match part {
                    ContentPart::InputText(text) => {
                        ContentPart::InputText(crate::held::redact(id, text))
                    }
                    other => other.clone(),
                })
                .collect(),
        },
        InputItem::FunctionCall {
            call_id,
            name,
            arguments,
        } => InputItem::FunctionCall {
            call_id: call_id.clone(),
            name: name.clone(),
            arguments: crate::held::redact(id, arguments),
        },
        InputItem::FunctionCallOutput { call_id, output } => InputItem::FunctionCallOutput {
            call_id: call_id.clone(),
            output: crate::held::redact(id, output),
        },
        other => other.clone(),
    }
}

/// Append a compaction marker and its usage. Resume rebuilds `input` from the marker,
/// then appends any items recorded after it. A deleted session is not written back.
pub fn record_compaction(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    usage: &Usage,
    meter: &str,
) -> Result<(), String> {
    write_compaction(id, cwd, model, items, &[], usage, meter, (0, 0))
}

/// [`record_compaction`] for a turn that compacted as it ran. `turn` is how
/// many of `items`, at the end, are the turn's own (saved only through the
/// compaction, so they take its time), and how many of its asks and replies
/// the compaction folded away.
///
/// The turn's thoughts are saved just before the compaction, with the
/// values held for the chat redacted, and show before the turn's own items.
#[allow(clippy::too_many_arguments)]
pub fn record_compacted_turn(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    turn: (usize, usize),
    thoughts: &[TurnThought],
    usage: &Usage,
    meter: &str,
) -> Result<(), String> {
    let (own, folded) = turn;
    let own = own.min(items.len());
    let start = items.len() - own;
    let mut items = items.to_vec();
    for item in &mut items[start..] {
        *item = redact_reply(id, item);
    }
    let thoughts: Vec<Record> = if own == 0 {
        Vec::new()
    } else {
        thoughts
            .iter()
            .filter_map(|t| thought_record(id, &t.thought))
            .collect()
    };
    write_compaction(
        id,
        cwd,
        model,
        &items,
        &thoughts,
        usage,
        meter,
        (own, folded),
    )
}

#[allow(clippy::too_many_arguments)]
fn write_compaction(
    id: &str,
    cwd: &str,
    model: &str,
    items: &[InputItem],
    before: &[Record],
    usage: &Usage,
    meter: &str,
    turn: (usize, usize),
) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    touch(&id, cwd, model)?;
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    let mut lines = Vec::new();
    let at = nyx_core::now_ms();
    let mut values: Vec<Value> = before
        .iter()
        .map(record_json)
        .chain([
            compaction_json(items, turn),
            usage_json(usage, meter, Some(at)),
        ])
        .collect();
    stamp_values_for_turn(&id, &mut values, false, true, at);
    for value in &values {
        serde_json::to_writer(&mut lines, value).map_err(|err| err.to_string())?;
        lines.push(b'\n');
    }
    append_lines(&id, &lines)?;
    drain_pending_after_close(&id);
    if tombstoned(&id) {
        let _ = take_typed_ask(&id);
        remove_chat_files(&id)?;
        return Ok(());
    }
    let _ = take_typed_ask(&id);
    bump_history();
    Ok(())
}

/// Append a usage record with no items, for side calls such as `/dream`.
/// A deleted session is not written back.
pub fn record_usage(
    id: &str,
    cwd: &str,
    model: &str,
    usage: &Usage,
    meter: &str,
) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    touch(&id, cwd, model)?;
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    let now_ms = nyx_core::now_ms();
    let mut val = usage_json(usage, meter, None);
    stamp_values_for_turn(&id, std::slice::from_mut(&mut val), false, true, now_ms);
    append_json(&id, &val)?;
    drain_pending_after_close(&id);
    if tombstoned(&id) {
        remove_chat_files(&id)?;
        return Ok(());
    }
    bump_history();
    Ok(())
}

/// Append a local emoji reaction event (`removed = true` removes that emoji).
pub fn append_reaction(id: &str, entry: &ReactionEntry, removed: bool) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) || entry.message_id.trim().is_empty() || entry.emoji.trim().is_empty() {
        return Ok(());
    }
    let entry = ReactionEntry {
        message_id: entry.message_id.trim().to_string(),
        emoji: entry.emoji.trim().to_string(),
        ts_ms: entry.ts_ms,
        model: trimmed(entry.model.as_deref()),
        route: trimmed(entry.route.as_deref()),
        rating: entry.rating,
        kind: trimmed(entry.kind.as_deref()),
        arm: trimmed(entry.arm.as_deref()),
        burst: entry.burst,
    };
    let ts_ms = if entry.ts_ms > 0 {
        entry.ts_ms
    } else {
        nyx_core::now_ms()
    };
    touch(&id, "", entry.model.as_deref().unwrap_or(""))?;
    let mut val = record_json(&Record::Reaction { entry, removed });
    let turn_id = nyx_core::mesh_chat::new_sync_turn_id();
    nyx_core::mesh_chat::stamp_record_value(&mut val, &turn_id, 0, ts_ms);
    append_json(&id, &val)?;
    bump_history();
    Ok(())
}

/// `v` trimmed, `None` when blank.
fn trimmed(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Append a local quoted-reply link for a user message.
pub fn append_reply_link(id: &str, message_id: &str, reply: &ReplyRef) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) || message_id.trim().is_empty() || reply.id.trim().is_empty() {
        return Ok(());
    }
    touch(&id, "", "")?;
    let mut val = record_json(&Record::ReplyLink {
        message_id: message_id.trim().to_string(),
        reply_to_id: reply.id.trim().to_string(),
        reply_to_role: reply.role.trim().to_string(),
        reply_to_text: reply.text.clone(),
    });
    let turn_id = nyx_core::mesh_chat::new_sync_turn_id();
    nyx_core::mesh_chat::stamp_record_value(&mut val, &turn_id, 0, nyx_core::now_ms());
    append_json(&id, &val)?;
    Ok(())
}

/// Append the producing model and route for an assistant message id, with
/// the learner's task type and arm when it saw the turn.
pub fn append_turn_route(
    id: &str,
    message_id: &str,
    model: &str,
    route: &str,
    kind: Option<&str>,
    arm: Option<&str>,
) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    if tombstoned(&id) || message_id.trim().is_empty() {
        return Ok(());
    }
    touch(&id, "", model)?;
    let mut val = record_json(&Record::TurnRoute {
        message_id: message_id.trim().to_string(),
        origin: TurnOrigin {
            model: model.trim().to_string(),
            route: route.trim().to_string(),
            kind: trimmed(kind),
            arm: trimmed(arm),
        },
    });
    let turn_id = nyx_core::mesh_chat::new_sync_turn_id();
    nyx_core::mesh_chat::stamp_record_value(&mut val, &turn_id, 0, nyx_core::now_ms());
    append_json(&id, &val)?;
    Ok(())
}

/// Fold chronological reaction records into active reactions keyed by `message_id`.
pub fn active_reactions(info: &SessionInfo) -> BTreeMap<String, Vec<ReactionEntry>> {
    let mut out: BTreeMap<String, Vec<ReactionEntry>> = BTreeMap::new();
    for record in &info.records {
        if matches!(record, Record::Compaction { .. }) {
            out.clear();
            continue;
        }
        if let Record::Reaction { entry, removed } = record {
            let list = out.entry(entry.message_id.clone()).or_default();
            if *removed {
                list.retain(|e| e.emoji != entry.emoji);
                if list.is_empty() {
                    out.remove(&entry.message_id);
                }
            } else if let Some(existing) = list.iter_mut().find(|e| e.emoji == entry.emoji) {
                *existing = entry.clone();
            } else {
                list.push(entry.clone());
            }
        }
    }
    out
}

/// One signal row per active reaction, oldest first. A reaction saved
/// without a task type or arm (0.122) takes its message's turn route's.
pub fn reaction_rows(info: &SessionInfo) -> Vec<ReactionRow> {
    let routes = turn_routes(info);
    let mut rows: Vec<ReactionRow> = active_reactions(info)
        .values()
        .flatten()
        .map(|entry| {
            let mut row = ReactionRow::from_entry(&info.id, entry);
            if let Some(origin) = routes.get(&entry.message_id) {
                row.kind = row.kind.or_else(|| origin.kind.clone());
                row.arm = row.arm.or_else(|| origin.arm.clone());
            }
            row
        })
        .collect();
    rows.sort_by_key(|row| row.ts_ms);
    rows
}

/// Whether `emoji` was ever added to `message_id` in this chat, even if it
/// was taken back or a compaction came after.
pub fn reacted_before(info: &SessionInfo, message_id: &str, emoji: &str) -> bool {
    info.records.iter().any(|record| {
        matches!(record, Record::Reaction { entry, removed: false }
            if entry.message_id == message_id && entry.emoji == emoji)
    })
}

/// Reply-to links persisted on a session keyed by message id.
pub fn reply_links(info: &SessionInfo) -> BTreeMap<String, ReplyRef> {
    let mut out = BTreeMap::new();
    for record in &info.records {
        if matches!(record, Record::Compaction { .. }) {
            out.clear();
            continue;
        }
        if let Record::ReplyLink {
            message_id,
            reply_to_id,
            reply_to_role,
            reply_to_text,
        } = record
        {
            out.insert(
                message_id.clone(),
                ReplyRef {
                    id: reply_to_id.clone(),
                    role: reply_to_role.clone(),
                    text: reply_to_text.clone(),
                },
            );
        }
    }
    out
}

/// What produced each assistant message, keyed by message id.
pub fn turn_routes(info: &SessionInfo) -> BTreeMap<String, TurnOrigin> {
    let mut out = BTreeMap::new();
    for record in &info.records {
        if matches!(record, Record::Compaction { .. }) {
            out.clear();
            continue;
        }
        if let Record::TurnRoute { message_id, origin } = record {
            out.insert(message_id.clone(), origin.clone());
        }
    }
    out
}

/// Copy a session into a new id with `forked_from` set. No production caller:
/// desktop `/bg`/`/send` use a fresh session. Kept so tests can exercise
/// `delete_forks_of` (still used when deleting a chat).
pub fn fork_session(id: &str) -> Result<SessionInfo, String> {
    let mut info = load_session(id)?;
    let new_id = format!("native-{}", nyx_core::uid("n"));
    info.forked_from = std::mem::replace(&mut info.id, new_id.clone());
    info.created = nyx_core::now_ms();
    with_session_lock(&new_id, || write_session(&info))?;
    bump_history();
    Ok(info)
}

pub fn rename_session(id: &str, title: &str) -> Result<(), String> {
    let title = crate::session_title::sanitize_user_rename(title);
    let id = safe_id(id)?.to_string();
    crate::session_title::cancel_upgrade(&id);
    if tombstoned(&id) {
        return Ok(());
    }
    let now_ms = nyx_core::now_ms();
    with_session_lock(&id, || {
        let path = session_file(&id)?;
        if path.is_file() {
            // Existing sessions: never fall through to an empty write_session —
            // a header-update failure must propagate so history is preserved.
            update_header_in_place_locked(&path, |map| {
                map.insert("title".into(), json!(title));
                map.insert("renamed".into(), json!(true));
                map.insert("titleProvenance".into(), json!(TitleProvenance::User));
                map.insert("titleUpdatedMs".into(), json!(now_ms));
            })?;
            return Ok(());
        }
        let info = SessionInfo {
            id: id.clone(),
            title,
            created: now_ms,
            cwd: String::new(),
            model: String::new(),
            renamed: true,
            title_provenance: TitleProvenance::User,
            usage: Usage::default(),
            meter: String::new(),
            forked_from: String::new(),
            records: Vec::new(),
        };
        write_session(&info)
    })?;
    bump_history();
    Ok(())
}

/// A deleted chat's session file and its span trace.
fn remove_chat_files(id: &str) -> Result<(), String> {
    let _ = fs::remove_file(session_file(id)?);
    let _ = crate::harness::span_retention::remove_session_spans(&crate::perm::config_dir(), id);
    Ok(())
}

/// Every session with a run or a reply going now.
pub fn live_session_ids() -> HashSet<String> {
    let mut ids: HashSet<String> = runs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .keys()
        .cloned()
        .collect();
    ids.extend(
        replying()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .keys()
            .cloned(),
    );
    ids
}

/// Cancel any run bound to this id, then remove the file and its span trace.
pub fn delete_session(id: &str) -> Result<(), String> {
    let id = safe_id(id)?.to_string();
    crate::session_title::cancel_upgrade(&id);
    let path = session_file(&id)?;
    let workspace = read_head(&path, &id)
        .map(|head| {
            let cwd = head.cwd.trim();
            if cwd.is_empty() {
                PathBuf::from(".")
            } else {
                PathBuf::from(cwd)
            }
        })
        .unwrap_or_else(|| PathBuf::from("."));
    // SessionEnd / on_session_delete hooks need the session attached once.
    let _hooks = crate::hooks::attach(&id, &workspace, false);
    crate::hooks::on_session_delete(&id, &workspace);
    crate::outbound_hooks::emit_session(
        &crate::perm::config_dir(),
        "SessionEnd",
        &id,
        json!({"reason": "delete"}),
    );
    drop(_hooks);
    with_session_lock(&id, || {
        tombstone(&id);
        active_turns()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        crate::tools::lsp::shutdown_session(&id);
        stop_run(&id);
        if path.is_file() {
            fs::remove_file(&path).map_err(|err| err.to_string())?;
        }
        let _ =
            crate::harness::span_retention::remove_session_spans(&crate::perm::config_dir(), &id);
        Ok(())
    })?;
    let root = sessions_dir();
    let media = root.join(&id);
    let real_dir = fs::symlink_metadata(&media).is_ok_and(|meta| meta.is_dir());
    if real_dir && media != root {
        let _ = fs::remove_dir_all(&media);
    }
    crate::tasks::forget_session(&id);
    crate::session_tools::forget_session(&id);
    crate::held::forget_session(&id);
    crate::lead::set_lead_session(&id, false);
    crate::free_response_cache::forget_chat(&crate::perm::app_config_dir(), &id);
    bump_history();
    Ok(())
}

/// Delete every saved session forked from one of `ids`, and the forks of
/// those forks. Returns the ids it deleted. Only the header line of each
/// file is read.
pub fn delete_forks_of(ids: &[String]) -> Vec<String> {
    let mut parents: HashSet<String> = ids.iter().map(|id| id.trim().to_string()).collect();
    parents.retain(|id| !id.is_empty());
    let mut deleted = Vec::new();
    loop {
        let found: Vec<String> = fork_headers()
            .into_iter()
            .filter(|(id, from)| parents.contains(from) && !parents.contains(id))
            .map(|(id, _)| id)
            .collect();
        if found.is_empty() {
            return deleted;
        }
        for id in found {
            if delete_session(&id).is_ok() {
                deleted.push(id.clone());
            }
            parents.insert(id);
        }
    }
}

/// `(id, forked_from)` for every saved session that was forked.
fn fork_headers() -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(sessions_dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut first = String::new();
        if std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut first).is_err() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(first.trim()) else {
            continue;
        };
        if let Some(header) = parse_header(&value, stem) {
            if !header.forked_from.is_empty() {
                out.push((header.id, header.forked_from));
            }
        }
    }
    out
}

/// A message the person deleted from a chat. The ask is found by its text;
/// `later` counts the same text asked again after it, so a message hidden by
/// a compaction never shifts which one is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forget<'a> {
    /// That user message.
    Ask { text: &'a str, later: usize },
    /// The reply after that user message: its assistant messages, tool calls,
    /// tool results and hidden steering notes, up to the next user message
    /// the transcript shows. `None` is the reply
    /// before any user message.
    Reply { ask: Option<(&'a str, usize)> },
}

/// What [`forget_message`] did to the saved session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forgotten {
    /// The records are gone; the model won't read them again.
    Removed,
    /// Nothing saved matched: the message never reached the model, or it is
    /// already folded into an earlier compaction's summary.
    NotSaved,
}

/// The reply still running in this chat: deleting under it would race its writes.
pub const FORGET_BUSY: &str = "Wait for the reply to finish, then delete the message.";

/// Take one message out of a saved session so the model never reads it again.
/// Records kept by an earlier compaction are searched too; a call and its
/// output always go together. Refuses while a run is live on `id` or the
/// agent loop is writing its reply.
pub fn forget_message(id: &str, what: Forget<'_>) -> Result<Forgotten, String> {
    let id = safe_id(id)?.to_string();
    let running = runs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(&id);
    let replying = replying()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(&id);
    if running || replying {
        return Err(FORGET_BUSY.into());
    }
    let forgot = with_session_lock(&id, || {
        if !session_file(&id)?.is_file() {
            return Ok(Forgotten::NotSaved);
        }
        let mut info = load_locked(&id)?;
        let visible = visible_slots(&info.records);
        // An ask goes out as typed, with files attached, or with a note the
        // app put before or after it (a resume recap, a skill's follow-up).
        // The same typed words win, attached files or not, newest first; the
        // wrapped ones count only when there aren't enough of those to reach
        // `later`.
        let asks: Vec<(usize, String, String)> = visible
            .iter()
            .enumerate()
            .filter_map(|(i, (_, item))| shown_ask(item).map(|t| (i, ask_key(&t), squash(&t))))
            .collect();
        let ask_at = |text: &str, later: usize| -> Option<usize> {
            let text = shown_user_text(text);
            let want = squash(&text);
            if want.is_empty() {
                return None;
            }
            let key = ask_key(&text);
            let pick = |hit: &dyn Fn(&str, &str) -> bool| {
                asks.iter()
                    .filter(|(_, k, t)| hit(k, t))
                    .map(|(i, _, _)| *i)
                    .rev()
                    .nth(later)
            };
            pick(&|k, _| k == key).or_else(|| pick(&|_, t| wraps(t, &want)))
        };
        let doomed: Vec<Slot> = match what {
            Forget::Ask { text, later } => match ask_at(text, later) {
                Some(i) => vec![visible[i].0],
                None => Vec::new(),
            },
            Forget::Reply { ask } => {
                let start = match ask {
                    Some((text, later)) => ask_at(text, later).map(|i| i + 1),
                    None => Some(0),
                };
                match start {
                    Some(start) => {
                        let span: Vec<&(Slot, InputItem)> = visible[start..]
                            .iter()
                            .take_while(|(_, item)| {
                                shown_ask(item).is_none()
                                    && !crate::compact::is_compaction_message(item)
                            })
                            .collect();
                        let mut reply: Vec<Slot> = if span.iter().any(|(_, i)| is_reply_item(i)) {
                            span.into_iter()
                                .filter(|(_, item)| is_reply_item(item) || is_steering_note(item))
                                .map(|(slot, _)| *slot)
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let ask = start.checked_sub(1).map(|i| visible[i].0);
                        let thoughts = reply_thoughts(&info.records, ask, &reply);
                        reply.extend(thoughts);
                        reply
                    }
                    None => Vec::new(),
                }
            }
        };
        if doomed.is_empty() {
            return Ok(Forgotten::NotSaved);
        }
        let before = numbered_slots(&info);
        let moved = drop_slots(&mut info.records, &doomed);
        let id_map = message_id_remap(&before, &moved, &numbered_slots(&info));
        remap_post_compaction_metadata(&mut info.records, &id_map);
        write_session(&info)?;
        Ok(Forgotten::Removed)
    })?;
    if forgot == Forgotten::Removed {
        bump_history();
    }
    Ok(forgot)
}

/// Where each message the chat numbers `m-0`, `m-1`, … is stored: the
/// messages [`shown_rows`] shows, less the ones the shell's transcript
/// (`history::lines`) leaves out.
fn numbered_slots(info: &SessionInfo) -> Vec<Option<Slot>> {
    let mut last_ask = String::new();
    let mut out = Vec::new();
    for (slot, row) in slotted_rows(info) {
        let ShownRow::Message { role, text } = row else {
            continue;
        };
        if nyx_core::hide_from_transcript(role, &text) {
            continue;
        }
        let shown = if role == "assistant" {
            match nyx_core::creative_moments::parse_message(&text) {
                Some((caption, _)) => caption.to_string(),
                None => nyx_core::collapse_exact_repeat_with(
                    &nyx_core::scrub_visible_assistant_text_for(
                        &nyx_core::objectives::without_markers(
                            &nyx_core::split_chip_trailer(&text).0,
                        ),
                        nyx_core::user_requested_writing(&last_ask),
                    ),
                    nyx_core::user_asked_to_repeat(&last_ask),
                ),
            }
        } else {
            let clean = nyx_core::chat_meta::parse_reply_context(&text)
                .1
                .to_string();
            last_ask = text;
            clean
        };
        if !shown.trim().is_empty() {
            out.push(slot);
        }
    }
    out
}

/// Each surviving message's id before a delete and after it.
fn message_id_remap(
    before: &[Option<Slot>],
    moved: &dyn Fn(Slot) -> Option<Slot>,
    after: &[Option<Slot>],
) -> HashMap<String, String> {
    let now: HashMap<Option<Slot>, usize> = after
        .iter()
        .enumerate()
        .map(|(i, slot)| (*slot, i))
        .collect();
    before
        .iter()
        .enumerate()
        .filter_map(|(old, slot)| {
            let slot = match slot {
                Some(slot) => Some(moved(*slot)?),
                None => None,
            };
            now.get(&slot)
                .map(|new| (format!("m-{old}"), format!("m-{new}")))
        })
        .collect()
}

fn remap_post_compaction_metadata(records: &mut Vec<Record>, id_map: &HashMap<String, String>) {
    let start = records
        .iter()
        .rposition(|r| matches!(r, Record::Compaction { .. }))
        .map_or(0, |i| i + 1);
    let mut idx = 0usize;
    records.retain_mut(|rec| {
        let keep = if idx < start {
            true
        } else {
            match rec {
                Record::Reaction {
                    entry: ReactionEntry { message_id, .. },
                    ..
                }
                | Record::TurnRoute { message_id, .. } => {
                    if let Some(next) = id_map.get(message_id) {
                        *message_id = next.clone();
                        true
                    } else {
                        false
                    }
                }
                Record::ReplyLink {
                    message_id,
                    reply_to_id,
                    ..
                } => {
                    if let Some(next) = id_map.get(message_id) {
                        *message_id = next.clone();
                        if let Some(next_target) = id_map.get(reply_to_id) {
                            *reply_to_id = next_target.clone();
                        }
                        true
                    } else {
                        false
                    }
                }
                Record::Item(InputItem::Message { role, content }) if role == "user" => {
                    for part in content.iter_mut() {
                        if let ContentPart::InputText(txt) = part {
                            let (maybe_reply, tail) = nyx_core::chat_meta::parse_reply_context(txt);
                            if let Some(mut reply) = maybe_reply {
                                if let Some(next_target) = id_map.get(&reply.id) {
                                    if next_target != &reply.id {
                                        reply.id = next_target.clone();
                                        *txt = format!(
                                            "{}{}",
                                            nyx_core::chat_meta::format_reply_context(&reply),
                                            tail
                                        );
                                    }
                                }
                            }
                        }
                    }
                    true
                }
                _ => true,
            }
        };
        idx += 1;
        keep
    });
}

/// Where a visible item sits: a top-level record, or item `j` of the
/// compaction record at `i`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Top(usize),
    Kept(usize, usize),
}

/// The items the model reads, in order, with where each one is stored.
fn visible_slots(records: &[Record]) -> Vec<(Slot, InputItem)> {
    let mut out = Vec::new();
    for (i, record) in records.iter().enumerate() {
        match record {
            Record::Compaction { items, .. } => {
                out.clear();
                for (j, item) in items.iter().enumerate() {
                    out.push((Slot::Kept(i, j), item.clone()));
                }
            }
            Record::Item(item) => out.push((Slot::Top(i), item.clone())),
            Record::Usage { .. }
            | Record::Thought(_)
            | Record::Reaction { .. }
            | Record::ReplyLink { .. }
            | Record::TurnRoute { .. }
            | Record::TurnOpen { .. }
            | Record::BackgroundDelivery(_)
            | Record::FailedCalls(_) => {}
        }
    }
    out
}

/// The saved thoughts of the reply whose items are `reply`, after `ask`: the
/// ones from the ask to the line that closes the turn, or, for a reply a
/// compaction kept, the ones saved just before that compaction.
fn reply_thoughts(records: &[Record], ask: Option<Slot>, reply: &[Slot]) -> Vec<Slot> {
    let at = |slot: Slot| match slot {
        Slot::Top(i) | Slot::Kept(i, _) => i,
    };
    let Some(last) = reply.iter().copied().map(at).max() else {
        return Vec::new();
    };
    let usage = |r: &Record| matches!(r, Record::Usage { .. });
    let range = if matches!(records.get(last), Some(Record::Compaction { .. })) {
        let from = records[..last].iter().rposition(usage).map_or(0, |u| u + 1);
        from..last
    } else {
        let from = ask.map_or(0, |slot| at(slot) + 1);
        let end = records[last..]
            .iter()
            .position(usage)
            .map_or(records.len(), |u| last + u);
        // Which of its calls failed is saved right after its usage.
        from..records.len().min(end + 2)
    };
    range
        .filter(|&i| match &records[i] {
            Record::Thought(_) => true,
            Record::FailedCalls(_) => matches!(reply.first(), Some(Slot::Top(_))),
            _ => false,
        })
        .map(Slot::Top)
        .collect()
}

/// Pair each Kept compaction item to the Top record it stands for, using the
/// same newest-first occurrence matching as [`replay`]. Earlier duplicates
/// map to earlier Tops; later duplicates map to later Tops.
fn kept_to_top_map(records: &[Record], comp_i: usize) -> HashMap<usize, usize> {
    let Some(Record::Compaction { items, own, .. }) = records.get(comp_i) else {
        return HashMap::new();
    };
    let first_own = items.len() - *own;
    let since = records[..comp_i]
        .iter()
        .rposition(|r| matches!(r, Record::Usage { .. }))
        .map_or(0, |u| u + 1);
    let mut map = HashMap::new();
    let pair_region = |kept_js: &[usize],
                       range: std::ops::Range<usize>,
                       map: &mut HashMap<usize, usize>| {
        let tops: Vec<usize> = records[range.clone()]
            .iter()
            .enumerate()
            .filter_map(|(off, rec)| matches!(rec, Record::Item(_)).then_some(range.start + off))
            .collect();
        let mut left = tops.len();
        for &j in kept_js.iter().rev() {
            let Some(target) = items.get(j) else {
                continue;
            };
            if let Some(pos) = tops[..left].iter().rposition(
                |&ti| matches!(&records[ti], Record::Item(item) if shows_same(item, target)),
            ) {
                map.insert(j, tops[pos]);
                left = pos;
            }
        }
    };
    let prior: Vec<usize> = (0..first_own).collect();
    let own_js: Vec<usize> = (first_own..items.len()).collect();
    pair_region(&prior, 0..since, &mut map);
    pair_region(&own_js, since..comp_i, &mut map);
    map
}

/// Drops `doomed` and answers where each surviving slot went.
fn drop_slots(records: &mut Vec<Record>, doomed: &[Slot]) -> impl Fn(Slot) -> Option<Slot> + use<> {
    let mut kept: Vec<(usize, Vec<usize>)> = Vec::new();
    for slot in doomed {
        if let Slot::Kept(i, j) = *slot {
            match kept.iter_mut().find(|(at, _)| *at == i) {
                Some((_, js)) => js.push(j),
                None => kept.push((i, vec![j])),
            }
        }
    }
    // Display keeps the original Top lines across compaction. When a Kept
    // copy is forgotten, drop the Top that stands for that same occurrence
    // (occurrence-aligned), never every Top with the same text and never the
    // wrong duplicate.
    let mut also_top: Vec<usize> = Vec::new();
    for &(comp_i, ref js) in &kept {
        let paired = kept_to_top_map(records, comp_i);
        for &j in js {
            if let Some(&ti) = paired.get(&j) {
                also_top.push(ti);
            }
        }
    }
    let dropped_kept = kept.clone();
    for (i, js) in kept {
        if let Some(Record::Compaction { items, own, .. }) = records.get_mut(i) {
            let first_own = items.len() - *own;
            *own -= js.iter().filter(|&&j| j >= first_own).count();
            let mut j = 0;
            items.retain(|_| {
                let keep = !js.contains(&j);
                j += 1;
                keep
            });
        }
    }
    let mut gone: HashSet<usize> = also_top.into_iter().collect();
    gone.extend(doomed.iter().filter_map(|slot| match slot {
        Slot::Top(i) => Some(*i),
        Slot::Kept(..) => None,
    }));
    let mut next = Vec::with_capacity(records.len());
    let mut left = 0;
    for i in 0..records.len() {
        if gone.contains(&i) {
            next.push(None);
        } else {
            next.push(Some(left));
            left += 1;
        }
    }
    let mut i = 0;
    records.retain(|_| {
        i += 1;
        next[i - 1].is_some()
    });
    move |slot| match slot {
        Slot::Top(i) => next.get(i).copied().flatten().map(Slot::Top),
        Slot::Kept(i, j) => {
            let at = next.get(i).copied().flatten()?;
            let js = dropped_kept
                .iter()
                .find(|(comp, _)| *comp == i)
                .map_or(&[][..], |(_, js)| js.as_slice());
            (!js.contains(&j)).then(|| Slot::Kept(at, j - js.iter().filter(|&&d| d < j).count()))
        }
    }
}

/// The person's words in a user message; `None` for anything else.
fn user_text(item: &InputItem) -> Option<String> {
    match item {
        InputItem::Message { role, content } if role == "user" => {
            let text = visible_text(role, content);
            let stripped = nyx_core::chat_meta::parse_reply_context(&text).1;
            let chosen = if stripped.trim().is_empty() {
                text
            } else {
                stripped.to_string()
            };
            (!chosen.trim().is_empty()).then_some(chosen)
        }
        _ => None,
    }
}

/// A message the transcript may show, with its role there and its text.
/// Harness steering, compaction text and discarded stubs stay model-only.
fn transcript_message(role: &str, content: &[ContentPart]) -> Option<(&'static str, String)> {
    if role == "system" {
        return None;
    }
    let text = visible_text(role, content);
    let role = if role == "assistant" {
        "assistant"
    } else {
        "user"
    };
    (!nyx_core::hide_from_transcript(role, &text)).then_some((role, text))
}

/// The person's words in a user message the transcript shows.
fn shown_ask(item: &InputItem) -> Option<String> {
    match item {
        InputItem::Message { role, content } if role == "user" => {
            transcript_message(role, content)?;
            user_text(item)
        }
        _ => None,
    }
}

/// A hidden note the app put in a reply for the model.
fn is_steering_note(item: &InputItem) -> bool {
    matches!(item, InputItem::Message { role, content }
        if role == "user"
            && nyx_core::is_harness_steering_text(&visible_text(role, content)))
}

/// What two asks are compared on: the words typed, without the card, files,
/// pictures and attached context that went with them. Files sent alone
/// compare by their chip labels. `askKey` in ui/src/DeleteMessage.tsx
/// counts repeats the same way.
fn ask_key(text: &str) -> String {
    let body = nyx_core::card_report::split_card_carry(text).map_or(text, |(_, user)| user);
    let context = format!("\n\n{}\n", nyx_core::ATTACHED_CONTEXT_HEADER);
    let body = body
        .split_once(context.as_str())
        .map_or(body, |(before, _)| before);
    let (words, chips) = nyx_core::attach::split_attached(body, |line| {
        line == "[image]" || line == crate::image_budget::OLD_IMAGE_PLACEHOLDER
    });
    let words = squash(words);
    if !words.is_empty() {
        words
    } else if !chips.is_empty() {
        squash(&chips.join(" "))
    } else {
        squash(text)
    }
}

/// Part of a reply: what the model said and the tools it ran. System notes
/// and xAI's opaque compaction items stay.
fn is_reply_item(item: &InputItem) -> bool {
    match item {
        InputItem::Message { role, .. } => role == "assistant",
        InputItem::FunctionCall { .. }
        | InputItem::FunctionCallOutput { .. }
        | InputItem::Reasoning { .. } => true,
        InputItem::ServerCompaction { .. } => false,
    }
}

/// `sent` is `ask` with a note before or after it, on a word boundary.
fn wraps(sent: &str, ask: &str) -> bool {
    sent == ask
        || sent.starts_with(&format!("{ask} "))
        || sent.ends_with(&format!(" {ask}"))
        || sent.contains(&format!(" {ask} "))
}

/// Text compared for a match: whitespace runs read as one space.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn export_markdown(id: &str) -> Result<String, String> {
    let info = load_session(id)?;
    let mut out = format!("# {}\n", info.title);
    let mut last_user_ask = String::new();
    for record in &visible_records(&info.records) {
        match record {
            Record::Item(InputItem::Message { role, .. }) if role == "system" => {}
            Record::Item(InputItem::Message { role, content }) => {
                let text = visible_text(role, content);
                let shown_role = if role == "assistant" {
                    "assistant"
                } else {
                    "user"
                };
                if nyx_core::hide_from_transcript(shown_role, &text) {
                    continue;
                }
                let text = if shown_role == "assistant" {
                    nyx_core::scrub_visible_assistant_text_for(
                        &text,
                        nyx_core::user_requested_writing(&last_user_ask),
                    )
                } else {
                    last_user_ask = text.clone();
                    text
                };
                if text.trim().is_empty() {
                    continue;
                }
                let heading = if role == "assistant" {
                    "Assistant"
                } else {
                    "User"
                };
                out.push_str(&format!("\n## {heading}\n\n{text}\n"));
            }
            Record::Item(InputItem::FunctionCall {
                name, arguments, ..
            }) => {
                out.push_str(&format!("\n## Tool {name}\n\n{arguments}\n"));
            }
            Record::Item(InputItem::FunctionCallOutput { output, .. }) => {
                out.push_str(&format!("\n## Tool result\n\n{output}\n"));
            }
            Record::Item(InputItem::ServerCompaction { .. }) => {
                out.push_str(&format!("\n_{COMPACTED_NOTE}_\n"));
            }
            Record::Item(InputItem::Reasoning { .. }) => {}
            Record::Usage { usage, meter, .. } => {
                let line = usage_label(
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.reasoning_tokens,
                    usage.cost_in_usd_ticks,
                    meter,
                );
                if !line.is_empty() {
                    out.push_str(&format!("\n## Usage\n\n{line}\n"));
                }
            }
            Record::Compaction { .. }
            | Record::Thought(_)
            | Record::Reaction { .. }
            | Record::ReplyLink { .. }
            | Record::TurnRoute { .. }
            | Record::TurnOpen { .. }
            | Record::BackgroundDelivery(_)
            | Record::FailedCalls(_) => {}
        }
    }
    Ok(out)
}

pub fn transcript_pairs(info: &SessionInfo) -> Vec<(String, String)> {
    pairs_of(info, true, false)
}

/// [`transcript_pairs`] with the saved thoughts where they were shown, as
/// `("thought", text)`: what the chat view replays.
pub fn shown_pairs(info: &SessionInfo) -> Vec<(String, String)> {
    pairs_of(info, true, true)
}

/// [`transcript_pairs`] without the tool calls and their results: only
/// what was said.
pub fn message_pairs(info: &SessionInfo) -> Vec<(String, String)> {
    pairs_of(info, false, false)
}

/// A message [`transcript_pairs`] shows as the user's.
fn is_shown_ask(item: &InputItem) -> bool {
    matches!(item, InputItem::Message { role, content }
        if role != "system" && role != "assistant" && !visible_text(role, content).trim().is_empty())
}

/// A message [`transcript_pairs`] shows at all.
fn is_shown_message(item: &InputItem) -> bool {
    matches!(item, InputItem::Message { role, content }
        if role != "system" && !visible_text(role, content).trim().is_empty())
}

/// The transcript replayed record by record: what is in view, with each
/// message's time, and how many messages compactions took out of view.
struct Replay {
    visible: Vec<Seen>,
    hidden: usize,
}

struct Seen {
    item: InputItem,
    at: Option<u64>,
}

/// Replays the records. A message gets the time of the usage line that closes
/// its turn. A compaction keeps some messages it replaced (the last ask, maybe
/// its reply): each kept message is matched, newest first and in order, to a
/// replaced message that shows the same ([`message_key`]), and keeps that
/// one's time. The rest (its summary and rules) take the compaction's own
/// time. So do the own items of a turn that compacted as it ran, which were
/// never saved on their own, even when an older ask reads the same.
fn replay(records: &[Record]) -> Replay {
    let mut visible: Vec<Seen> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut hidden = 0;
    for (i, record) in records.iter().enumerate() {
        match record {
            Record::Item(item) => {
                open.push(visible.len());
                visible.push(Seen {
                    item: item.clone(),
                    at: None,
                });
            }
            Record::Usage { at, .. } => open.drain(..).for_each(|j| visible[j].at = *at),
            Record::Thought(_)
            | Record::Reaction { .. }
            | Record::ReplyLink { .. }
            | Record::TurnRoute { .. }
            | Record::TurnOpen { .. }
            | Record::BackgroundDelivery(_)
            | Record::FailedCalls(_) => {}
            Record::Compaction { items, own, folded } => {
                let at = match records.get(i + 1) {
                    Some(Record::Usage { at, .. }) => *at,
                    _ => None,
                };
                let prior = std::mem::take(&mut visible);
                visible = items
                    .iter()
                    .map(|item| Seen {
                        item: item.clone(),
                        at,
                    })
                    .collect();
                open.clear();
                let before = shown(&prior);
                let before_keys: Vec<_> = before
                    .iter()
                    .map(|&p| message_key(&prior[p].item))
                    .collect();
                // The kept messages that came from before: all but the
                // turn's own ones at the end.
                let first_own = items.len() - own.min(&items.len());
                let after: Vec<usize> = shown(&visible)
                    .into_iter()
                    .filter(|&k| k < first_own)
                    .collect();
                let mut left = before.len();
                let mut matched = 0;
                for &k in after.iter().rev() {
                    let key = message_key(&visible[k].item);
                    if let Some(at) = before_keys[..left].iter().rposition(|p| *p == key) {
                        visible[k].at = prior[before[at]].at;
                        left = at;
                        matched += usize::from(is_counted(&prior[before[at]].item));
                    }
                }
                let counted = before.iter().filter(|&&p| is_counted(&prior[p].item));
                hidden += counted.count() - matched + folded;
            }
        }
    }
    Replay { visible, hidden }
}

/// A message as the transcript shows it: its role and visible text, with an
/// image that was later swapped for the removed-image note still an image.
/// Two copies of a message match on this, whatever images the model's copy
/// has lost since it was saved.
fn message_key(item: &InputItem) -> Option<(String, String)> {
    let InputItem::Message { role, content } = item else {
        return None;
    };
    let content: Vec<ContentPart> = content
        .iter()
        .map(|part| match part {
            ContentPart::InputText(text) if text == crate::image_budget::OLD_IMAGE_PLACEHOLDER => {
                ContentPart::InputImage(String::new())
            }
            other => other.clone(),
        })
        .collect();
    Some((role.clone(), visible_text(role, &content)))
}

/// Whether two items are copies of one: equal, or messages that show the same
/// ([`message_key`]).
pub(crate) fn shows_same(a: &InputItem, b: &InputItem) -> bool {
    match (message_key(a), message_key(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

/// Where the messages [`transcript_pairs`] shows sit in `items`.
fn shown(items: &[Seen]) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, seen)| is_shown_message(&seen.item))
        .map(|(i, _)| i)
        .collect()
}

/// A user message in [`transcript_pairs`]: when it was answered, and what
/// it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserLine {
    /// The time of the turn it was saved with (see [`replay`]). `None` for
    /// turns saved before usage lines carried a time. A turn whose usage line
    /// was lost to a torn write takes the next turn's time.
    pub at: Option<u64>,
    pub kind: UserKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserKind {
    /// Something the person (or the app on their behalf) sent.
    Ask,
    /// The image a tool returned, sent as a user message after its result.
    ToolImage,
    /// A note the app added for the model (a cabin note, a helper's notice).
    Note,
    /// A compaction's summary, ledger or rules.
    Compaction,
}

/// Every user message in [`transcript_pairs`], in order.
pub fn user_lines(info: &SessionInfo) -> Vec<UserLine> {
    let visible = replay(&info.records).visible;
    visible
        .iter()
        .enumerate()
        .filter(|(_, seen)| is_shown_ask(&seen.item))
        .map(|(_, seen)| {
            let kind = if crate::compact::is_compaction_message(&seen.item) {
                UserKind::Compaction
            } else if is_tool_image(&seen.item) {
                UserKind::ToolImage
            } else if crate::compact::is_app_note(&seen.item) {
                UserKind::Note
            } else {
                UserKind::Ask
            };
            UserLine { at: seen.at, kind }
        })
        .collect()
}

/// The message the run adds after a tool result that carried an image:
/// "image from {tool}" and the image, or the note that replaced it. Known by
/// its shape alone, since a compaction can keep it without the result
/// before it.
fn is_tool_image(item: &InputItem) -> bool {
    let InputItem::Message { role, content } = item else {
        return false;
    };
    let tool_name = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    };
    match content.as_slice() {
        [ContentPart::InputText(label), image] if role == "user" => {
            label.strip_prefix("image from ").is_some_and(tool_name)
                && match image {
                    ContentPart::InputImage(_) => true,
                    ContentPart::InputText(text) => {
                        text == crate::image_budget::OLD_IMAGE_PLACEHOLDER
                    }
                }
        }
        _ => false,
    }
}

/// A message the transcript counts: an ask or a reply, not a tool's image,
/// a note the app added, or a compaction's own text.
pub(crate) fn is_counted(item: &InputItem) -> bool {
    is_shown_message(item)
        && !is_tool_image(item)
        && !crate::compact::is_app_note(item)
        && !crate::compact::is_compaction_message(item)
}

/// How many asks and replies compactions took out of the transcript, less
/// the ones they kept.
pub fn compacted_messages(info: &SessionInfo) -> usize {
    replay(&info.records).hidden
}

fn pairs_of(info: &SessionInfo, tools: bool, thoughts: bool) -> Vec<(String, String)> {
    shown_rows(info)
        .into_iter()
        .filter_map(|row| match row {
            ShownRow::Message { role, text } => Some((role.to_string(), text)),
            ShownRow::Thought(thought) => {
                (thoughts && !thought.is_redacted()).then(|| ("thought".into(), thought.text))
            }
            ShownRow::Call {
                name, arguments, ..
            } => tools.then(|| ("assistant".into(), format!("Tool {name}\n{arguments}"))),
            ShownRow::Output { output, .. } => {
                tools.then(|| ("assistant".into(), format!("Tool result\n{output}")))
            }
        })
        .collect()
}

/// One thing the chat view shows of a saved turn, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShownRow {
    /// `role` is `user` or `assistant`.
    Message {
        role: &'static str,
        text: String,
    },
    Thought(Thought),
    Call {
        call_id: String,
        name: String,
        arguments: String,
    },
    Output {
        call_id: String,
        output: String,
        failed: bool,
    },
}

/// The saved chat as its view replays it: messages, thoughts, and each tool
/// call and result where it ran.
pub fn shown_rows(info: &SessionInfo) -> Vec<ShownRow> {
    slotted_rows(info).into_iter().map(|(_, row)| row).collect()
}

/// [`shown_rows`] with where each message is stored. Other rows, and the
/// note that a turn was cut off, have no slot.
fn slotted_rows(info: &SessionInfo) -> Vec<(Option<Slot>, ShownRow)> {
    let mut rows = Vec::new();
    let mut slots: HashMap<usize, Slot> = HashMap::new();
    let mut last_user_ask = String::new();
    for (slot, record) in &visible_record_slots(&info.records) {
        match record {
            Record::Item(InputItem::Message { role, content }) if role != "system" => {
                let Some((role, text)) = transcript_message(role, content) else {
                    continue;
                };
                if role == "assistant" {
                    let writing = nyx_core::user_requested_writing(&last_user_ask);
                    let keep = nyx_core::user_asked_to_repeat(&last_user_ask);
                    let parts = nyx_core::scrub_leaked_assistant_for(&text, writing);
                    if parts.leaked && parts.answer.trim().is_empty() {
                        if !parts.thought.trim().is_empty() {
                            rows.push(ShownRow::Thought(parts.thought.into()));
                        }
                        continue;
                    }
                    let scrubbed = if parts.leaked {
                        parts.answer
                    } else {
                        nyx_core::scrub_visible_assistant_text_for(&text, writing)
                    };
                    let text = nyx_core::collapse_exact_repeat_with(&scrubbed, keep);
                    if text.trim().is_empty() {
                        continue;
                    }
                    if rows.last().is_some_and(|row| {
                        matches!(
                            row,
                            ShownRow::Message {
                                role: "assistant",
                                text: prev
                            } if prev.trim() == text.trim()
                        )
                    }) {
                        continue;
                    }
                    slots.insert(rows.len(), *slot);
                    rows.push(ShownRow::Message { role, text });
                    continue;
                }
                if !text.trim().is_empty() {
                    last_user_ask = text.clone();
                    slots.insert(rows.len(), *slot);
                    rows.push(ShownRow::Message { role, text });
                }
            }
            Record::Item(InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            }) => rows.push(ShownRow::Call {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            }),
            Record::Item(InputItem::FunctionCallOutput { call_id, output }) => {
                rows.push(ShownRow::Output {
                    call_id: call_id.clone(),
                    output: output.clone(),
                    failed: false,
                });
            }
            Record::Thought(thought) => rows.push(ShownRow::Thought(thought.clone())),
            Record::FailedCalls(ids) => {
                for id in ids {
                    // The newest result with this id: some models number
                    // their calls from one again each turn.
                    let result = rows.iter_mut().rev().find_map(|row| match row {
                        ShownRow::Output {
                            call_id, failed, ..
                        } if call_id == id => Some(failed),
                        _ => None,
                    });
                    if let Some(failed) = result {
                        *failed = true;
                    }
                }
            }
            _ => {}
        }
    }
    if turn_was_interrupted(info) {
        rows.push(ShownRow::Message {
            role: "assistant",
            text: INTERRUPTED_HERE.into(),
        });
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| (slots.get(&i).copied(), row))
        .collect()
}

/// A message as the person saw it: a user turn loses the `<cabin-volatile>`
/// notes the cabin put in front of it for the model and the finished task
/// a queued message starts with, and a shell line sent from `/sh`, `$ ` or
/// the Command page shows as the line typed.
fn visible_text(role: &str, content: &[ContentPart]) -> String {
    let text = message_text(content);
    if role != "user" {
        return text;
    }
    shown_user_text(&text)
}

fn shown_user_text(text: &str) -> String {
    let shown = without_handoff(crate::prefix_cache::visible_user_text(text));
    match nyx_core::shell_line::command_of(shown) {
        Some(command) => format!("$ {command}"),
        None => shown.to_string(),
    }
}

/// How the finished task's record opens in front of a queued message
/// (`context_block` in src-tauri/src/chat_handoff.rs).
const HANDOFF_HEAD: &str = "Finished task\nid: ";
/// How that record ends; the queued message follows.
const HANDOFF_END: &str = "\n\nNext task\n\n";

/// `text` without the finished task's record in front of it. Older records
/// hold the record before them as their goal, each with an end of its own.
fn without_handoff(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(HANDOFF_HEAD) else {
        return text;
    };
    let Some(mut goal) = rest
        .split_once('\n')
        .and_then(|(_, rest)| rest.strip_prefix("goal: "))
    else {
        return text;
    };
    if !goal.contains("\nstatus: done\nresult: ") {
        return text;
    }
    let mut ends = 1;
    while let Some(inner) = goal
        .strip_prefix(HANDOFF_HEAD)
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(_, rest)| rest.strip_prefix("goal: "))
    {
        ends += 1;
        goal = inner;
    }
    // A goal cut short lost its inner ends, so the last end stands in.
    let found: Vec<usize> = goal.match_indices(HANDOFF_END).map(|(at, _)| at).collect();
    match found.get(ends - 1).or(found.last()) {
        Some(at) => &goal[at + HANDOFF_END.len()..],
        None => text,
    }
}

fn message_text(content: &[ContentPart]) -> String {
    let mut parts = Vec::new();
    for part in content {
        match part {
            ContentPart::InputText(text) => {
                if !text.is_empty() {
                    parts.push(text.as_str());
                }
            }
            ContentPart::InputImage(_) => parts.push("[image]"),
        }
    }
    parts.join("\n")
}

fn default_title(title: &str, id: &str) -> bool {
    let title = title.trim();
    title.is_empty() || title == "Chat" || title == id
}

/// Update only selected fields on line 0 (the JSON header) of a session file,
/// preserving ALL unknown header keys and every subsequent line byte-for-byte
/// (including `syncId`, `syncTs`, `syncTurn`, `syncSeq`, and `turn_open`).
/// Caller must hold [`with_session_lock`].
fn update_header_in_place_locked(
    path: &Path,
    mutate: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Result<(), String> {
    let raw = fs::read(path).map_err(|err| err.to_string())?;
    // Skip leading empty lines so this matches `split_kept_lines` / `read_session`.
    let mut offset = 0usize;
    loop {
        if offset >= raw.len() {
            return Err("session header line is incomplete".into());
        }
        let Some(rel_nl) = raw[offset..].iter().position(|&b| b == b'\n') else {
            return Err("session header line is incomplete".into());
        };
        let line = &raw[offset..offset + rel_nl];
        if line.iter().all(|&b| b == b' ' || b == b'\t' || b == b'\r') {
            offset += rel_nl + 1;
            continue;
        }
        let head_str = std::str::from_utf8(line).map_err(|err| err.to_string())?;
        let mut head: Value = serde_json::from_str(head_str).map_err(|err| err.to_string())?;
        let Some(map) = head.as_object_mut() else {
            return Err("session header is not a JSON object".into());
        };
        if map.get("engine").and_then(Value::as_str) != Some(ENGINE) {
            return Err("not a native session".into());
        }
        mutate(map);
        let mut buf = Vec::new();
        if offset > 0 {
            buf.extend_from_slice(&raw[..offset]);
        }
        buf.extend(serde_json::to_vec(&head).map_err(|err| err.to_string())?);
        buf.extend_from_slice(&raw[offset + rel_nl..]);
        return nyx_core::work_file::write_private_atomic(path, &buf);
    }
}

fn user_ask_turn_count(info: &SessionInfo) -> usize {
    user_lines(info)
        .into_iter()
        .filter(|l| l.kind == UserKind::Ask)
        .count()
}

pub(crate) fn can_upgrade_title_after_turn_one(id: &str) -> bool {
    let Ok(id) = safe_id(id) else {
        return false;
    };
    if tombstoned(id) {
        return false;
    }
    with_session_lock(id, || load_locked(id))
        .map(|info| {
            !info.renamed
                && info.title_provenance == TitleProvenance::Derived
                && user_ask_turn_count(&info) == 1
        })
        .unwrap_or(false)
}

/// Atomically recheck cancel flag, tombstone, provenance, and turn count before
/// upgrading a session title from `Derived` to `LocalModel`.
pub(crate) fn apply_local_model_title(
    id: &str,
    title: &str,
    cancel: &CancelToken,
) -> Result<bool, String> {
    let id = safe_id(id)?.to_string();
    let applied = with_session_lock(&id, || {
        if cancel.is_cancelled() || tombstoned(&id) {
            return Ok(false);
        }
        let info = load_locked(&id)?;
        if info.renamed
            || info.title_provenance >= TitleProvenance::LocalModel
            || user_ask_turn_count(&info) != 1
        {
            return Ok(false);
        }
        let path = session_file(&id)?;
        let now_ms = nyx_core::now_ms();
        update_header_in_place_locked(&path, |map| {
            map.insert("title".into(), json!(title));
            map.insert("titleProvenance".into(), json!(TitleProvenance::LocalModel));
            map.insert("titleUpdatedMs".into(), json!(now_ms));
        })?;
        Ok(true)
    })?;
    if applied {
        bump_history();
    }
    Ok(applied)
}

fn note_title(id: &str, user_text: &str) -> Result<(), String> {
    if user_text.trim().is_empty() || tombstoned(id) {
        return Ok(());
    }
    with_session_lock(id, || {
        let info = load_locked(id)?;
        if info.renamed
            || info.title_provenance > TitleProvenance::Derived
            || !default_title(&info.title, id)
        {
            return Ok(());
        }
        let title = local_title(user_text);
        if title == info.title || tombstoned(id) {
            return Ok(());
        }
        let path = session_file(id)?;
        let now_ms = nyx_core::now_ms();
        update_header_in_place_locked(&path, |map| {
            map.insert("title".into(), json!(title));
            map.insert("titleProvenance".into(), json!(TitleProvenance::Derived));
            map.insert("titleUpdatedMs".into(), json!(now_ms));
        })
    })
}

fn touch(id: &str, cwd: &str, model: &str) -> Result<(), String> {
    if tombstoned(id) {
        return Ok(());
    }
    let path = session_file(id)?;
    with_session_lock(id, || {
        if tombstoned(id) {
            return Ok(());
        }
        // A file with no whole line yet (a header torn by a crash, or the empty
        // file its repair leaves) gets the header again: a turn appended after
        // it would otherwise read back as a chat with no header.
        let headless = path.is_file() && !has_whole_line(&path);
        if path.is_file() && !headless {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let header = header_json(&SessionHead {
            id: id.to_string(),
            title: "Chat".into(),
            created: nyx_core::now_ms(),
            cwd: cwd.to_string(),
            model: model.to_string(),
            renamed: false,
            title_provenance: TitleProvenance::Derived,
            forked_from: String::new(),
        });
        let mut bytes = serde_json::to_vec(&header).map_err(|err| err.to_string())?;
        bytes.push(b'\n');
        if headless {
            return replace_file(&path, &bytes);
        }
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(&bytes).map_err(|err| err.to_string())?;
                file.flush().map_err(|err| err.to_string())?;
                let _ = file.sync_all();
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    })
}

/// The file holds a `\n`-ended line that is not blank: what
/// [`split_kept_lines`] keeps as a header. Reads only up to that line.
fn has_whole_line(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) if line.last() != Some(&b'\n') => return false,
            Ok(_) if line.iter().all(u8::is_ascii_whitespace) => {}
            Ok(_) => return true,
        }
    }
}

fn append_json(id: &str, value: &Value) -> Result<(), String> {
    let mut line = serde_json::to_vec(value).map_err(|err| err.to_string())?;
    line.push(b'\n');
    append_lines(id, &line)
}

/// Append whole `\n`-ended lines in one write, then sync once.
fn append_lines(id: &str, lines: &[u8]) -> Result<(), String> {
    if tombstoned(id) {
        return Ok(());
    }
    let path = session_file(id)?;
    with_session_lock(id, || {
        if tombstoned(id) || !path.is_file() {
            return Ok(());
        }
        let mut file = OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(|err| err.to_string())?;
        file.write_all(lines).map_err(|err| err.to_string())?;
        file.flush().map_err(|err| err.to_string())?;
        let _ = file.sync_all();
        Ok(())
    })
}

/// Replace the whole file. The caller holds [`with_session_lock`] from before it read
/// what it writes back.
fn write_session(info: &SessionInfo) -> Result<(), String> {
    if tombstoned(&info.id) {
        return Ok(());
    }
    let path = session_file(&info.id)?;
    let mut bytes = Vec::new();
    push_line(
        &mut bytes,
        &header_json(&SessionHead {
            id: info.id.clone(),
            title: info.title.clone(),
            created: info.created,
            cwd: info.cwd.clone(),
            model: info.model.clone(),
            renamed: info.renamed,
            title_provenance: info.title_provenance,
            forked_from: info.forked_from.clone(),
        }),
    )?;
    for record in &info.records {
        push_line(&mut bytes, &record_json(record))?;
    }
    replace_file(&path, &bytes)
}

fn push_line(buf: &mut Vec<u8>, value: &Value) -> Result<(), String> {
    let line = serde_json::to_vec(value).map_err(|err| err.to_string())?;
    buf.extend_from_slice(&line);
    buf.push(b'\n');
    Ok(())
}

fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "session path has no parent".to_string())?;
    fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("session.jsonl");
    let tmp = parent.join(format!(".{name}.tmp"));
    {
        let mut file = fs::File::create(&tmp).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.flush().map_err(|err| err.to_string())?;
        let _ = file.sync_all();
    }
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        err.to_string()
    })
}

fn read_session(path: &Path, fallback_id: &str, repair: bool) -> Result<SessionInfo, String> {
    let raw = fs::read(path).map_err(|err| err.to_string())?;
    if raw.is_empty() {
        return Err("empty session".into());
    }
    let (lines, torn) = split_kept_lines(&raw);
    if lines.is_empty() {
        if repair {
            let _ = replace_file(path, b"");
        }
        return Err("empty session".into());
    }
    let header_value: Value = serde_json::from_str(&lines[0]).map_err(|err| err.to_string())?;
    let header = parse_header(&header_value, fallback_id)
        .ok_or_else(|| "session header is missing".to_string())?;
    let mut records = Vec::new();
    for line in lines.iter().skip(1) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(record) = parse_record(&value) {
            records.push(record);
        }
    }
    if repair && torn {
        // Rewrite ONLY the valid kept raw lines so unknown header keys,
        // unknown record types, and write-time `sync*` stamps survive intact.
        let mut repaired = lines.join("\n").into_bytes();
        repaired.push(b'\n');
        nyx_core::work_file::write_private_atomic(path, &repaired)?;
    }
    Ok(assemble(header, records))
}

fn assemble(header: SessionHead, records: Vec<Record>) -> SessionInfo {
    let mut usage = Usage::default();
    let mut meter = String::new();
    for record in &records {
        if let Record::Usage {
            usage: turn,
            meter: turn_meter,
            ..
        } = record
        {
            usage.add(turn);
            if !turn_meter.is_empty() {
                meter = turn_meter.clone();
            }
        }
    }
    SessionInfo {
        id: header.id,
        title: header.title,
        created: header.created,
        cwd: header.cwd,
        model: header.model,
        renamed: header.renamed,
        title_provenance: header.title_provenance,
        usage,
        meter,
        forked_from: header.forked_from,
        records,
    }
}

/// Drop a torn last line. `torn` is true when the file should be rewritten.
fn split_kept_lines(raw: &[u8]) -> (Vec<String>, bool) {
    let mut repair = !raw.ends_with(b"\n");
    let text = String::from_utf8_lossy(raw);
    let mut parts: Vec<&str> = text.split('\n').collect();
    if repair || parts.last().is_some_and(|line| line.is_empty()) {
        parts.pop();
    }
    if parts
        .last()
        .is_some_and(|line| serde_json::from_str::<Value>(line).is_err())
    {
        parts.pop();
        repair = true;
    }
    let lines = parts
        .into_iter()
        .map(str::to_string)
        .filter(|line| !line.is_empty())
        .collect();
    (lines, repair)
}

fn parse_header(value: &Value, fallback_id: &str) -> Option<SessionHead> {
    if value.get("engine").and_then(|engine| engine.as_str()) != Some(ENGINE) {
        return None;
    }
    let id = string_field(value, "id");
    let id = if id.is_empty() {
        fallback_id.to_string()
    } else {
        id
    };
    let title = string_field(value, "title");
    let raw_renamed = value
        .get("renamed")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false);
    let title_provenance = match value
        .get("titleProvenance")
        .and_then(Value::as_str)
    {
        Some("user") => TitleProvenance::User,
        Some("local_model") => TitleProvenance::LocalModel,
        Some("derived") => TitleProvenance::Derived,
        _ if raw_renamed => TitleProvenance::User,
        _ => TitleProvenance::Derived,
    };
    let renamed = raw_renamed || title_provenance == TitleProvenance::User;
    Some(SessionHead {
        id,
        title: if title.is_empty() {
            "Chat".into()
        } else {
            title
        },
        created: u64_field(value, "created"),
        cwd: string_field(value, "cwd"),
        model: string_field(value, "model"),
        renamed,
        title_provenance,
        forked_from: string_field(value, "forkedFrom"),
    })
}

fn parse_record(value: &Value) -> Option<Record> {
    match value.get("type").and_then(|kind| kind.as_str())? {
        "message" => {
            let role = string_field(value, "role");
            let role = if role.is_empty() { "user".into() } else { role };
            let mut content = Vec::new();
            if let Some(parts) = value.get("content").and_then(|content| content.as_array()) {
                for part in parts {
                    match part.get("type").and_then(|kind| kind.as_str()) {
                        Some("input_text") => {
                            content.push(ContentPart::InputText(string_field(part, "text")));
                        }
                        Some("input_image") => {
                            content.push(ContentPart::InputImage(string_field(part, "image_url")));
                        }
                        _ => {}
                    }
                }
            }
            Some(Record::Item(InputItem::Message { role, content }))
        }
        "function_call" => Some(Record::Item(InputItem::FunctionCall {
            call_id: string_field(value, "call_id"),
            name: string_field(value, "name"),
            arguments: string_field(value, "arguments"),
        })),
        "function_call_output" => Some(Record::Item(InputItem::FunctionCallOutput {
            call_id: string_field(value, "call_id"),
            output: string_field(value, "output"),
        })),
        REASONING_RECORD => value
            .get("raw")
            .and_then(Value::as_str)
            .and_then(|raw| InputItem::reasoning(raw, &string_field(value, "model")))
            .map(Record::Item),
        SERVER_COMPACTION_RECORD => value
            .get("raw")
            .and_then(Value::as_str)
            .and_then(InputItem::server_compaction)
            .map(|item| Record::Item(item.with_digest(&string_field(value, "digest")))),
        "usage" => Some(Record::Usage {
            usage: Usage {
                input_tokens: u64_field(value, "input_tokens"),
                output_tokens: u64_field(value, "output_tokens"),
                reasoning_tokens: u64_field(value, "reasoning_tokens"),
                cost_in_usd_ticks: i64_field(value, "cost_in_usd_ticks"),
                cached_tokens: u64_field(value, "cached_tokens"),
            },
            meter: string_field(value, "meter"),
            at: value.get("at").and_then(Value::as_u64),
        }),
        "compaction" => {
            let mut items = Vec::new();
            if let Some(rows) = value.get("items").and_then(|rows| rows.as_array()) {
                for row in rows {
                    if let Some(Record::Item(item)) = parse_record(row) {
                        items.push(item);
                    }
                }
            }
            let count = |key: &str| {
                let n = value.get(key).and_then(Value::as_u64).unwrap_or(0);
                usize::try_from(n).unwrap_or(usize::MAX)
            };
            let own = count("own").min(items.len());
            let folded = count("folded");
            Some(Record::Compaction { items, own, folded })
        }
        THOUGHT_RECORD => Some(Record::Thought(Thought {
            text: string_field(value, "text"),
            // One this version doesn't know shows as plain thinking.
            source: value
                .get("source")
                .and_then(|source| ThoughtSource::deserialize(source).ok()),
        })),
        REACTION_RECORD => Some(Record::Reaction {
            entry: ReactionEntry {
                message_id: string_field(value, "messageId"),
                emoji: string_field(value, "emoji"),
                ts_ms: u64_field(value, "tsMs"),
                model: opt_string_field(value, "model"),
                route: opt_string_field(value, "route"),
                rating: value
                    .get("rating")
                    .and_then(Value::as_i64)
                    .and_then(|n| i8::try_from(n).ok()),
                kind: opt_string_field(value, "kind"),
                arm: opt_string_field(value, "arm"),
                burst: value
                    .get("burst")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
            },
            removed: value
                .get("removed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        REPLY_LINK_RECORD => Some(Record::ReplyLink {
            message_id: string_field(value, "messageId"),
            reply_to_id: string_field(value, "replyToId"),
            reply_to_role: string_field(value, "replyToRole"),
            reply_to_text: string_field(value, "replyToText"),
        }),
        TURN_ROUTE_RECORD => Some(Record::TurnRoute {
            message_id: string_field(value, "messageId"),
            origin: TurnOrigin {
                model: string_field(value, "model"),
                route: string_field(value, "route"),
                kind: opt_string_field(value, "kind"),
                arm: opt_string_field(value, "arm"),
            },
        }),
        FAILED_CALLS_RECORD => Some(Record::FailedCalls(
            value
                .get("callIds")?
                .as_array()?
                .iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect(),
        )),
        BACKGROUND_DELIVERY_RECORD => Some(Record::BackgroundDelivery(string_field(value, "key"))),
        TURN_OPEN_RECORD => Some(Record::TurnOpen {
            at: value.get("at").and_then(Value::as_u64).unwrap_or(0),
        }),
        _ => None,
    }
}

fn replay_items(records: &[Record]) -> Vec<InputItem> {
    let mut items = Vec::new();
    for record in records {
        match record {
            Record::Item(item) => items.push(item.clone()),
            Record::Usage { .. }
            | Record::Thought(_)
            | Record::Reaction { .. }
            | Record::ReplyLink { .. }
            | Record::TurnRoute { .. }
            | Record::TurnOpen { .. }
            | Record::BackgroundDelivery(_)
            | Record::FailedCalls(_) => {}
            Record::Compaction { items: rebuilt, .. } => items = rebuilt.clone(),
        }
    }
    items
}

/// Display transcript: keep every original saved line. A compaction marker
/// never drops or replaces earlier visible records. Non-artifact items from
/// the compaction that were never saved on their own lines (the `own` tail,
/// or a kept ask/reply with no Top copy) are appended once. Model context
/// still uses [`replay_items`].
fn visible_records(records: &[Record]) -> Vec<Record> {
    visible_record_slots(records)
        .into_iter()
        .map(|(_, record)| record)
        .collect()
}

/// [`visible_records`] with where each one is stored.
fn visible_record_slots(records: &[Record]) -> Vec<(Slot, Record)> {
    let mut out: Vec<(Slot, Record)> = Vec::new();
    for (i, record) in records.iter().enumerate() {
        match record {
            Record::Compaction { items, .. } => {
                // Thoughts of a mid-turn compact sit just before the marker
                // and are already in `out`. Recover any compaction item that
                // is not an artifact and not already present as a saved line.
                for (j, item) in items.iter().enumerate() {
                    if crate::compact::is_compaction_message(item) {
                        continue;
                    }
                    if out.iter().any(|(_, entry)| match entry {
                        Record::Item(existing) => shows_same(existing, item),
                        _ => false,
                    }) {
                        continue;
                    }
                    out.push((Slot::Kept(i, j), Record::Item(item.clone())));
                }
            }
            other => out.push((Slot::Top(i), other.clone())),
        }
    }
    out
}

fn header_json(header: &SessionHead) -> Value {
    let mut value = json!({
        "id": header.id,
        "title": header.title,
        "created": header.created,
        "cwd": header.cwd,
        "model": header.model,
        "engine": ENGINE,
        "renamed": header.renamed,
        "titleProvenance": header.title_provenance,
    });
    if !header.forked_from.is_empty() {
        value["forkedFrom"] = json!(header.forked_from);
    }
    value
}

fn record_json(record: &Record) -> Value {
    match record {
        Record::Item(item) => item_json(item),
        Record::Usage { usage, meter, at } => usage_json(usage, meter, *at),
        Record::Compaction { items, own, folded } => compaction_json(items, (*own, *folded)),
        Record::Thought(thought) => {
            let mut v = json!({"type": THOUGHT_RECORD, "text": thought.text});
            if let Some(source) = thought.source {
                v["source"] = json!(source);
            }
            v
        }
        Record::Reaction { entry, removed } => {
            let mut v = json!({
                "type": REACTION_RECORD,
                "messageId": entry.message_id,
                "emoji": entry.emoji,
                "removed": removed,
                "tsMs": entry.ts_ms,
            });
            put_opt(&mut v, "model", entry.model.as_deref());
            put_opt(&mut v, "route", entry.route.as_deref());
            if let Some(r) = entry.rating {
                v["rating"] = json!(r);
            }
            put_opt(&mut v, "kind", entry.kind.as_deref());
            put_opt(&mut v, "arm", entry.arm.as_deref());
            if let Some(k) = entry.burst {
                v["burst"] = json!(k);
            }
            v
        }
        Record::ReplyLink {
            message_id,
            reply_to_id,
            reply_to_role,
            reply_to_text,
        } => json!({
            "type": REPLY_LINK_RECORD,
            "messageId": message_id,
            "replyToId": reply_to_id,
            "replyToRole": reply_to_role,
            "replyToText": reply_to_text,
        }),
        Record::TurnRoute { message_id, origin } => {
            let mut v = json!({
                "type": TURN_ROUTE_RECORD,
                "messageId": message_id,
                "model": origin.model,
                "route": origin.route,
            });
            put_opt(&mut v, "kind", origin.kind.as_deref());
            put_opt(&mut v, "arm", origin.arm.as_deref());
            v
        }
        Record::TurnOpen { at } => json!({"type": TURN_OPEN_RECORD, "at": at}),
        Record::FailedCalls(ids) => json!({"type": FAILED_CALLS_RECORD, "callIds": ids}),
        Record::BackgroundDelivery(key) => json!({"type": BACKGROUND_DELIVERY_RECORD, "key": key}),
    }
}

fn item_json(item: &InputItem) -> Value {
    match item {
        InputItem::Message { role, content } => {
            let parts: Vec<Value> = content
                .iter()
                .map(|part| match part {
                    ContentPart::InputText(text) => json!({"type": "input_text", "text": text}),
                    ContentPart::InputImage(url) => {
                        json!({"type": "input_image", "image_url": url})
                    }
                })
                .collect();
            json!({"type": "message", "role": role, "content": parts})
        }
        InputItem::FunctionCall {
            call_id,
            name,
            arguments,
        } => json!({
            "type": "function_call",
            "call_id": call_id,
            "name": name,
            "arguments": arguments,
        }),
        InputItem::FunctionCallOutput { call_id, output } => json!({
            "type": "function_call_output",
            "call_id": call_id,
            "output": output,
        }),
        // Its own type: `compaction` is this file's marker line. The item stays
        // the exact text xAI sent, as a string.
        InputItem::ServerCompaction { raw, digest } => {
            let mut record = json!({
                "type": SERVER_COMPACTION_RECORD,
                "raw": raw,
            });
            if !digest.is_empty() {
                record["digest"] = json!(digest);
            }
            record
        }
        // Same idea: the sealed item as the exact text xAI sent, and its model.
        InputItem::Reasoning { raw, model } => json!({
            "type": REASONING_RECORD,
            "raw": raw,
            "model": model,
        }),
    }
}

fn compaction_json(items: &[InputItem], (own, folded): (usize, usize)) -> Value {
    let mut value = json!({
        "type": "compaction",
        "items": items.iter().map(item_json).collect::<Vec<_>>(),
    });
    if own > 0 {
        value["own"] = json!(own);
    }
    if folded > 0 {
        value["folded"] = json!(folded);
    }
    value
}

fn usage_json(usage: &Usage, meter: &str, at: Option<u64>) -> Value {
    let mut value = json!({
        "type": "usage",
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "reasoning_tokens": usage.reasoning_tokens,
        "cost_in_usd_ticks": usage.cost_in_usd_ticks,
        "cached_tokens": usage.cached_tokens,
        "meter": meter,
    });
    if let Some(at) = at {
        value["at"] = json!(at);
    }
    value
}

fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|field| field.as_str())
        .unwrap_or("")
        .to_string()
}

/// A string field that is absent or empty reads as `None`.
fn opt_string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Set `key` only when `v` holds text, so old readers see the old line.
fn put_opt(line: &mut Value, key: &str, v: Option<&str>) {
    if let Some(v) = v.filter(|s| !s.is_empty()) {
        line[key] = json!(v);
    }
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(|field| field.as_u64()).unwrap_or(0)
}

fn i64_field(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(|field| field.as_i64()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn isolated(label: &str) -> (PathBuf, crate::perm::ConfigGuard) {
        let dir = std::env::temp_dir().join(format!(
            "gh-native-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    fn user(text: &str) -> InputItem {
        InputItem::Message {
            role: "user".into(),
            content: vec![
                ContentPart::InputText(text.into()),
                ContentPart::InputImage("data:image/png;base64,QQ==".into()),
            ],
        }
    }

    /// A summary as the compaction writes it.
    fn summary_of(text: &str) -> InputItem {
        user(&format!(
            "This session is being continued from a previous conversation that ran out of \
             context. The summary below covers the earlier portion of the conversation.\n\n\
             <conversation_summary>\n{text}\n</conversation_summary>"
        ))
    }

    fn assistant(text: &str) -> InputItem {
        InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    fn sample_items() -> Vec<InputItem> {
        vec![
            user("fix the dock"),
            assistant("On it."),
            InputItem::FunctionCall {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: r#"{"target_file":"note.txt"}"#.into(),
            },
            InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: "hello".into(),
            },
        ]
    }

    #[test]
    fn round_trip_write_read_resume_input() {
        let (_dir, _guard) = isolated("round");
        let id = "native-round";
        let usage = Usage {
            input_tokens: 12,
            output_tokens: 4,
            reasoning_tokens: 2,
            cost_in_usd_ticks: 84_000,
            cached_tokens: 0,
        };
        let items = sample_items();
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &usage,
            "SuperGrok pool",
            "fix the dock",
        )
        .unwrap();
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.title, "fix the dock");
        assert_eq!(loaded.cwd, "/work");
        assert_eq!(loaded.model, "grok-4.7");
        assert_eq!(loaded.usage, usage);
        assert_eq!(loaded.meter, "SuperGrok pool");
        let raw = fs::read_to_string(session_file(id).unwrap()).unwrap();
        let header: Value = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(header["engine"], json!("native"));
        assert!(raw.ends_with('\n'));
        assert_eq!(resume_input(id).unwrap(), items);
        assert_eq!(loaded.input(), items);
    }

    #[test]
    fn a_turn_appends_its_items_then_its_usage_one_line_each_in_order() {
        let (_dir, _guard) = isolated("lines");
        let id = "native-lines";
        let items = sample_items();
        let usage = Usage {
            input_tokens: 3,
            ..Usage::default()
        };
        let before = nyx_core::now_ms();
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &usage,
            "pool",
            "fix the dock",
        )
        .unwrap();
        let first = fs::read_to_string(session_file(id).unwrap()).unwrap();
        record_turn(id, "/work", "grok-4.7", &items, &usage, "pool", "again").unwrap();
        let after = nyx_core::now_ms();
        let raw = fs::read_to_string(session_file(id).unwrap()).unwrap();
        let expected: Vec<Value> = items
            .iter()
            .map(item_json)
            .chain([usage_json(&usage, "pool", None)])
            .collect();
        // Each usage line carries the time its turn was saved; the rest of
        // the line is the same as before turns had a time.
        let turn = |text: &str| -> Vec<Value> {
            text.lines()
                .skip(1)
                .map(|line| {
                    let mut value: Value = serde_json::from_str(line).unwrap();
                    if value["type"] == "usage" {
                        let at = value.as_object_mut().unwrap().remove("at");
                        let at = at.and_then(|at| at.as_u64()).expect("usage has a time");
                        assert!(
                            (before..=after).contains(&at),
                            "{at} not in {before}..={after}"
                        );
                    }
                    let obj = value.as_object_mut().unwrap();
                    assert!(obj
                        .remove("syncId")
                        .and_then(|v| v.as_str().map(|s| !s.is_empty()))
                        .unwrap_or(false));
                    assert!(obj.remove("syncTs").and_then(|v| v.as_u64()).is_some());
                    assert!(obj
                        .remove("syncTurn")
                        .and_then(|v| v.as_str().map(|s| !s.is_empty()))
                        .unwrap_or(false));
                    assert!(obj.remove("syncSeq").and_then(|v| v.as_u64()).is_some());
                    value
                })
                .collect()
        };
        assert_eq!(turn(&first), expected, "one line per item, then usage");
        let both: Vec<Value> = expected.iter().chain(expected.iter()).cloned().collect();
        assert_eq!(turn(&raw), both, "the second turn follows the first");
    }

    #[test]
    fn each_ask_keeps_the_time_its_turn_was_saved_through_a_rename() {
        let (_dir, _guard) = isolated("times");
        let id = "native-times";
        let usage = Usage::default();
        let before = nyx_core::now_ms();
        record_turn(id, "/work", "grok-4.7", &sample_items(), &usage, "", "fix").unwrap();
        let between = nyx_core::now_ms();
        let second = [user("and the bar"), assistant("Done.")];
        record_turn(id, "/work", "grok-4.7", &second, &usage, "", "bar").unwrap();
        let after = nyx_core::now_ms();
        let times = user_turn_times(&load_session(id).unwrap());
        assert_eq!(times.len(), 2, "{times:?}");
        let (first, last) = (times[0].unwrap(), times[1].unwrap());
        assert!(
            (before..=between).contains(&first),
            "{first} not in {before}..={between}"
        );
        assert!(
            (first..=after).contains(&last),
            "{last} not in {first}..={after}"
        );
        rename_session(id, "Dock and bar").unwrap();
        let renamed = load_session(id).unwrap();
        assert_eq!(renamed.title, "Dock and bar");
        assert_eq!(
            user_turn_times(&renamed),
            times,
            "a rewrite keeps the times"
        );
    }

    #[test]
    fn an_ask_saved_before_turns_had_a_time_has_none() {
        let (_dir, _guard) = isolated("untimed");
        let id = "native-untimed";
        let file = session_file(id).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lines = [
            json!({"id": id, "title": "Old", "created": 5, "cwd": "/work",
                "model": "grok-4.7", "engine": "native", "renamed": false}),
            item_json(&user("old ask")),
            item_json(&assistant("Old reply.")),
            usage_json(&Usage::default(), "", None),
        ];
        let raw: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(&file, raw).unwrap();
        assert_eq!(user_turn_times(&load_session(id).unwrap()), vec![None]);
    }

    #[cfg(unix)]
    #[test]
    fn background_delivery_replaces_the_chat_atomically_and_retries_once() {
        use std::io::Read;
        let (_dir, _guard) = isolated("background-atomic");
        let id = "native-background-atomic";
        ensure_background_chat(id, "/work", "grok-4.7", "Chat").unwrap();
        let file = session_file(id).unwrap();
        let before = fs::read(&file).unwrap();
        let tmp = file.parent().unwrap().join(format!(
            ".{}.background.tmp",
            file.file_name().unwrap().to_str().unwrap()
        ));

        // A failed write leaves the chat untouched.
        fs::create_dir(&tmp).unwrap();
        assert!(record_background_result(id, "bg-key", "Ferry at seven.").is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
        fs::remove_dir(&tmp).unwrap();

        // A crash while writing the replacement leaves only a partial temp file.
        fs::write(&tmp, b"partial replacement").unwrap();
        let mut original = fs::File::open(&file).unwrap();
        assert_eq!(
            record_background_result(id, "bg-key", "Ferry at seven.").unwrap(),
            BackgroundSave::Saved
        );
        let mut old_contents = Vec::new();
        original.read_to_end(&mut old_contents).unwrap();
        assert_eq!(old_contents, before);
        assert!(!tmp.exists());

        let info = load_session(id).unwrap();
        assert_eq!(
            info.records
                .iter()
                .filter(|r| matches!(r, Record::BackgroundDelivery(k) if k == "bg-key"))
                .count(),
            1
        );
        assert_eq!(
            record_background_result(id, "bg-key", "Ferry at seven.").unwrap(),
            BackgroundSave::AlreadySaved
        );
        let after = fs::read_to_string(&file).unwrap();
        assert_eq!(after.matches("Ferry at seven.").count(), 1);
    }

    #[test]
    fn compacted_messages_counts_what_compaction_hid() {
        let (_dir, _guard) = isolated("compacted");
        let id = "native-compacted";
        let usage = Usage::default();
        record_turn(id, "/work", "grok-4.7", &sample_items(), &usage, "", "fix").unwrap();
        assert_eq!(compacted_messages(&load_session(id).unwrap()), 0);
        let second = [user("and the bar"), assistant("Done.")];
        record_turn(id, "/work", "grok-4.7", &second, &usage, "", "bar").unwrap();
        let summary = [assistant("Summary: fixed the dock and the bar.")];
        record_compaction(id, "/work", "grok-4.7", &summary, &usage, "").unwrap();
        let info = load_session(id).unwrap();
        // Two asks and two replies went under the summary; tool steps aren't
        // messages.
        assert_eq!(compacted_messages(&info), 4);
        assert_eq!(user_turn_times(&info), Vec::<Option<u64>>::new());
    }

    fn user_turn_times(info: &SessionInfo) -> Vec<Option<u64>> {
        user_lines(info).iter().map(|line| line.at).collect()
    }

    fn user_kinds(info: &SessionInfo) -> Vec<UserKind> {
        user_lines(info).iter().map(|line| line.kind).collect()
    }

    /// Writes a chat by hand: per turn its items and a usage line at `at`.
    fn write_timed(id: &str, turns: &[(&[InputItem], u64)]) {
        let file = session_file(id).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut lines = vec![
            json!({"id": id, "title": "Chat", "created": 5, "cwd": "/work",
            "model": "grok-4.7", "engine": "native", "renamed": false}),
        ];
        for (items, at) in turns {
            lines.extend(items.iter().map(item_json));
            lines.push(usage_json(&Usage::default(), "", Some(*at)));
        }
        let raw: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(&file, raw).unwrap();
    }

    #[test]
    fn a_compaction_keeps_the_times_of_the_asks_it_kept_and_stamps_its_own() {
        let (_dir, _guard) = isolated("kept-times");
        let id = "native-kept-times";
        let usage = Usage::default();
        let first = [user("fix the dock"), assistant("On it.")];
        let second = [user("and the bar"), assistant("Done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        assert_eq!(
            user_turn_times(&load_session(id).unwrap()),
            vec![Some(1_000), Some(2_000)]
        );
        // A manual compact: a summary, then the last turn word for word.
        let summary = summary_of("Fixed the dock.");
        let kept = [summary.clone(), second[0].clone(), second[1].clone()];
        let before = nyx_core::now_ms();
        record_compaction(id, "/work", "grok-4.7", &kept, &usage, "").unwrap();
        let after = nyx_core::now_ms();
        let info = load_session(id).unwrap();
        assert_eq!(
            compacted_messages(&info),
            2,
            "only the first ask and its reply went"
        );
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 2, "{times:?}");
        let compacted_at = times[0].expect("the summary takes the compaction's time");
        assert!(
            (before..=after).contains(&compacted_at),
            "{compacted_at} not in {before}..={after}"
        );
        assert_eq!(times[1], Some(2_000), "the kept ask keeps its own time");
        // A turn that compacts as it runs is saved only by the compaction, so
        // its summary and its ask take that time.
        let third = [user("now the roof"), assistant("Roof done.")];
        let summary = summary_of("Dock and bar.");
        let kept = [summary, third[0].clone(), third[1].clone()];
        record_compacted_turn(id, "/work", "grok-4.7", &kept, (2, 0), &[], &usage, "").unwrap();
        let after_third = nyx_core::now_ms();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 2, "{times:?}");
        assert_eq!(times[0], times[1], "{times:?}");
        let roof = times[1].expect("the compacting turn has a time");
        assert!(
            (after..=after_third).contains(&roof),
            "{roof} not in {after}..={after_third}"
        );
        // The first compaction hid two messages, the second the bar ask and
        // its reply (the first summary isn't a message).
        assert_eq!(compacted_messages(&info), 4);
    }

    #[test]
    fn a_summary_compaction_that_kept_only_the_ask_keeps_its_time() {
        let (_dir, _guard) = isolated("summary-shape");
        let id = "native-summary-shape";
        let first = [user("fix the dock"), assistant("On it.")];
        let second = [user("and the bar"), assistant("Done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        // The summary path keeps the last ask but not its reply.
        let summary = summary_of("Dock and bar.");
        let rules = user("<standing_rules>\nKeep it short.\n</standing_rules>");
        let kept = [summary, rules, second[0].clone()];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 3, "{times:?}");
        assert_eq!(times[2], Some(2_000), "the kept ask keeps its own time");
        assert_eq!(
            times[0], times[1],
            "summary and rules share the compaction's time"
        );
        assert_ne!(times[0], Some(2_000));
        assert_eq!(compacted_messages(&info), 3, "the ask is still in view");
        assert_eq!(
            user_kinds(&info),
            [UserKind::Compaction, UserKind::Compaction, UserKind::Ask]
        );
    }

    #[test]
    fn deleting_the_reply_a_compaction_kept_keeps_the_asks_time() {
        let (_dir, _guard) = isolated("server-shape");
        let id = "native-server-shape";
        let first = [user("fix the dock"), assistant("On it.")];
        let second = [user("and the bar"), assistant("Done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        // The server path keeps the last ask and its reply.
        let summary = summary_of("Dock.");
        let kept = [summary, second[0].clone(), second[1].clone()];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        assert_eq!(compacted_messages(&load_session(id).unwrap()), 2);
        let what = Forget::Reply {
            ask: Some(("and the bar", 0)),
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let info = load_session(id).unwrap();
        // Display keeps the full original transcript (minus the forgotten
        // reply). Compaction artifacts never appear as chat lines.
        assert_eq!(
            message_pairs(&info)
                .into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>(),
            [
                "fix the dock\n[image]".to_string(),
                "On it.".to_string(),
                "and the bar\n[image]".to_string(),
            ],
            "the reply is gone; summary stays model-only"
        );
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 2, "{times:?}");
        assert_eq!(times[1], Some(2_000));
        assert_ne!(times[0], Some(2_000));
        // Forget removes the reply from both the compaction's kept items and
        // its original Top line, so only the first ask+reply stay hidden.
        assert_eq!(compacted_messages(&info), 2);
    }

    #[test]
    fn forgetting_latest_duplicate_ask_after_compaction_keeps_the_earlier_one() {
        let (_dir, _guard) = isolated("dup-continue");
        let id = "native-dup-continue";
        let first = [user("continue"), assistant("Step one done.")];
        let second = [user("continue"), assistant("Step two done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        // Compaction keeps only the latest "continue" (and its reply).
        let summary = summary_of("Two continues.");
        let kept = [summary, second[0].clone(), second[1].clone()];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        // Display still has both asks.
        let before = message_pairs(&load_session(id).unwrap())
            .into_iter()
            .filter(|(role, _)| role == "user")
            .map(|(_, text)| text)
            .collect::<Vec<_>>();
        assert_eq!(
            before,
            [
                "continue\n[image]".to_string(),
                "continue\n[image]".to_string(),
            ],
            "{before:?}"
        );
        // Forget only the latest "continue" (model view has one; later=0).
        let what = Forget::Ask {
            text: "continue",
            later: 0,
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let info = load_session(id).unwrap();
        let asks = message_pairs(&info)
            .into_iter()
            .filter(|(role, _)| role == "user")
            .map(|(_, text)| text)
            .collect::<Vec<_>>();
        assert_eq!(
            asks,
            ["continue\n[image]".to_string()],
            "earlier continue must survive: {asks:?}"
        );
        assert!(
            message_pairs(&info)
                .iter()
                .any(|(role, text)| role == "assistant" && text == "Step one done."),
            "earlier reply stays: {:?}",
            message_pairs(&info)
        );
        // Model context lost the kept ask; display still has the earlier Top.
        let input_asks: Vec<_> = info
            .input()
            .iter()
            .filter_map(user_text)
            .filter(|t| {
                let s = squash(t);
                s == "continue" || wraps(&s, "continue")
            })
            .collect();
        assert!(
            input_asks.is_empty(),
            "model no longer sees the forgotten kept ask: {input_asks:?}"
        );
    }

    #[test]
    fn forgetting_earlier_duplicate_ask_after_compaction_keeps_the_later_one() {
        let (_dir, _guard) = isolated("dup-continue-earlier");
        let id = "native-dup-continue-earlier";
        let first = [user("continue"), assistant("Step one done.")];
        let second = [user("continue"), assistant("Step two done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        // Compaction keeps both "continue" asks (and their replies).
        let summary = summary_of("Two continues.");
        let kept = [
            summary,
            first[0].clone(),
            first[1].clone(),
            second[0].clone(),
            second[1].clone(),
        ];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        assert_eq!(
            message_pairs(&load_session(id).unwrap())
                .into_iter()
                .filter(|(role, _)| role == "user")
                .map(|(_, text)| text)
                .collect::<Vec<_>>(),
            [
                "continue
[image]"
                    .to_string(),
                "continue
[image]"
                    .to_string(),
            ]
        );
        // Forget the earlier "continue" (later=1 from the end of model asks).
        let what = Forget::Ask {
            text: "continue",
            later: 1,
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let info = load_session(id).unwrap();
        let pairs = message_pairs(&info);
        let asks: Vec<_> = pairs
            .iter()
            .filter(|(role, _)| role == "user")
            .map(|(_, text)| text.clone())
            .collect();
        assert_eq!(
            asks,
            ["continue
[image]"
                .to_string()],
            "later continue must survive: {asks:?}"
        );
        assert!(
            pairs
                .iter()
                .any(|(role, text)| role == "assistant" && text == "Step two done."),
            "later reply stays: {pairs:?}"
        );
        assert!(
            pairs
                .iter()
                .any(|(role, text)| role == "assistant" && text == "Step one done."),
            "earlier reply stays (ask-only forget): {pairs:?}"
        );
        // Model still has the later kept continue, not the earlier one.
        let input_asks: Vec<_> = info
            .input()
            .iter()
            .filter_map(user_text)
            .filter(|t| {
                let s = squash(t);
                s == "continue" || wraps(&s, "continue")
            })
            .collect();
        assert_eq!(
            input_asks.len(),
            1,
            "exactly one continue left in model input: {input_asks:?}"
        );
    }

    #[test]
    fn shown_rows_keep_full_history_and_hide_compaction_artifacts() {
        let (_dir, _guard) = isolated("display-keep");
        let id = "native-display-keep";
        let usage = Usage::default();
        record_turn(id, "/work", "grok-4.7", &sample_items(), &usage, "", "fix").unwrap();
        let second = [user("and the bar"), assistant("Done.")];
        record_turn(id, "/work", "grok-4.7", &second, &usage, "", "bar").unwrap();
        let ledger = user(
            "<harness_ledger>\nKept by the app from the tool calls themselves.\n\
             Files written:\n- /home/user/SPEC.md\n</harness_ledger>",
        );
        let rules = user(
            "<standing_rules>\nKeep it short.\n\
             <dangerous_actions>\nnone\n</dangerous_actions>\n</standing_rules>",
        );
        let summary = summary_of("Fixed the dock and the bar.");
        let roof = [user("now the roof"), assistant("Roof done.")];
        let kept = [
            summary.clone(),
            ledger.clone(),
            rules.clone(),
            roof[0].clone(),
            roof[1].clone(),
        ];
        record_compacted_turn(id, "/work", "grok-4.7", &kept, (2, 0), &[], &usage, "").unwrap();
        let info = load_session(id).unwrap();

        let texts: Vec<String> = shown_rows(&info)
            .into_iter()
            .filter_map(|row| match row {
                ShownRow::Message { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("fix the dock")),
            "original ask stays: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "On it."),
            "original reply stays: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("and the bar")),
            "second ask stays: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Done."),
            "second reply stays: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("now the roof")),
            "compacting turn's own ask is recovered: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Roof done."),
            "compacting turn's own reply is recovered: {texts:?}"
        );
        for artifact in [
            "This session is being continued",
            "<harness_ledger>",
            "<standing_rules>",
            "<conversation_summary>",
            "<dangerous_actions>",
        ] {
            assert!(
                texts.iter().all(|t| !t.contains(artifact)),
                "artifact {artifact:?} leaked into display: {texts:?}"
            );
        }

        let md = export_markdown(id).unwrap();
        assert!(md.contains("fix the dock"), "{md}");
        assert!(md.contains("and the bar"), "{md}");
        assert!(md.contains("now the roof"), "{md}");
        assert!(!md.contains("<harness_ledger>"), "{md}");
        assert!(!md.contains("<standing_rules>"), "{md}");
        assert!(!md.contains("This session is being continued"), "{md}");

        // Model context still gets the compacted rebuild.
        let replay_text: String = info
            .input()
            .iter()
            .filter_map(|item| match item {
                InputItem::Message { content, .. } => Some(
                    content
                        .iter()
                        .filter_map(|part| match part {
                            ContentPart::InputText(t) => Some(t.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n---\n");
        assert!(
            replay_text.contains("This session is being continued"),
            "model still sees the summary: {replay_text}"
        );
        assert!(
            replay_text.contains("<harness_ledger>"),
            "model still sees the ledger: {replay_text}"
        );
        assert!(
            replay_text.contains("<standing_rules>"),
            "model still sees standing rules: {replay_text}"
        );
        assert!(
            !replay_text.contains("fix the dock"),
            "model context is compacted, not the full transcript: {replay_text}"
        );
    }

    #[test]
    fn shown_rows_keep_user_requested_repeats_on_reload() {
        let (_dir, _guard) = isolated("display-keep-repeat");
        let id = "native-display-keep-repeat";
        let unit = "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
        let doubled = format!("{unit}\n\n{unit}");
        let usage = Usage::default();
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("please say it twice"), assistant(&doubled)],
            &usage,
            "",
            "say it twice",
        )
        .unwrap();
        let accidental = format!("{unit}\n\n{unit}");
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("what color would you pick"), assistant(&accidental)],
            &usage,
            "",
            "color",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        let assistant: Vec<String> = shown_rows(&info)
            .into_iter()
            .filter_map(|row| match row {
                ShownRow::Message {
                    role: "assistant",
                    text,
                } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            assistant,
            vec![doubled, unit.to_string()],
            "requested double stays; accidental double folds: {assistant:?}"
        );
    }

    #[test]
    fn a_turn_that_took_a_ready_compaction_keeps_the_last_turns_times() {
        let (_dir, _guard) = isolated("bg-compact");
        let id = "native-bg-compact";
        let first = [user("fix the dock"), assistant("On it.")];
        let second = [user("and the bar"), assistant("Done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000)]);
        // A compaction made during the bar turn, used by the next one: it
        // holds the bar turn and the new roof turn.
        let summary = summary_of("Dock.");
        let roof = [user("now the roof"), assistant("Roof done.")];
        let kept = [
            summary,
            second[0].clone(),
            second[1].clone(),
            roof[0].clone(),
            roof[1].clone(),
        ];
        let before = nyx_core::now_ms();
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 3, "{times:?}");
        assert_eq!(times[1], Some(2_000), "the bar ask was saved on its own");
        let roof_at = times[2].unwrap();
        assert!(roof_at >= before, "{roof_at} < {before}");
        assert_eq!(
            times[0], times[2],
            "summary and the new ask share the compaction's time"
        );
        assert_eq!(compacted_messages(&info), 2, "only the dock turn went");
        // Deleting the bar reply the compaction kept moves no time.
        let what = Forget::Reply {
            ask: Some(("and the bar", 0)),
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let after = user_turn_times(&load_session(id).unwrap());
        assert_eq!(after, times, "{after:?}");
    }

    fn thought(calls: usize, texts: usize, text: &str) -> TurnThought {
        TurnThought {
            calls,
            texts,
            thought: text.into(),
        }
    }

    fn read_call(id: &str) -> [InputItem; 2] {
        [
            InputItem::FunctionCall {
                call_id: id.into(),
                name: "read_file".into(),
                arguments: "{}".into(),
            },
            InputItem::FunctionCallOutput {
                call_id: id.into(),
                output: "fn main() {}".into(),
            },
        ]
    }

    fn shown(id: &str) -> Vec<(String, String)> {
        shown_pairs(&load_session(id).unwrap())
            .into_iter()
            .map(|(role, text)| (role, text.lines().next().unwrap_or("").to_string()))
            .collect()
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(role, text)| (role.to_string(), text.to_string()))
            .collect()
    }

    #[test]
    fn a_dropped_draft_is_saved_as_a_thought_where_it_streamed() {
        let (_dir, _guard) = isolated("dropped-draft");
        let id = "native-dropped-draft";
        // A refusal streamed, left the reply (and the history), and the
        // answer came from the next try.
        let mut marks = ThoughtMarks::default();
        marks.text("I can't help ");
        marks.text("with that.");
        marks.end_step();
        marks.draft_dropped();
        marks.thought(&"Answer it here.".into());
        marks.text("Sure: 42.");
        // A failed draft leaves its stub in the history, which is no reply.
        marks.end_step();
        marks.text("Done already.");
        marks.draft_dropped();
        let items = [
            user("what is it?"),
            assistant("Sure: 42."),
            assistant(nyx_core::DISCARDED_ATTEMPT),
            user("note: check it"),
            assistant("Checked: 42."),
        ];
        marks.thought(&"Check it first.".into());
        marks.text("Checked: 42.");
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            &items,
            &marks.thoughts,
            &Usage::default(),
            "",
            "what is it?",
        )
        .unwrap();
        assert_eq!(
            shown(id),
            pairs(&[
                ("user", "what is it?"),
                ("thought", "I can't help with that."),
                ("thought", "Answer it here."),
                ("assistant", "Sure: 42."),
                ("user", "note: check it"),
                ("thought", "Done already."),
                ("thought", "Check it first."),
                ("assistant", "Checked: 42."),
            ])
        );
    }

    /// Lines from before sources were kept, and from a newer app with one this
    /// version doesn't know, still show as plain thinking.
    #[test]
    fn a_saved_thought_line_reads_back_with_the_source_it_names() {
        let read = |line: Value| match parse_record(&line) {
            Some(Record::Thought(thought)) => thought,
            other => panic!("{other:?}"),
        };
        for (line, thought) in [
            (json!({"type": "thought", "text": "a"}), "a".into()),
            (
                json!({"type": "thought", "text": "a", "source": "summary"}),
                Thought::summary("a"),
            ),
            (
                json!({"type": "thought", "text": "", "source": "redacted"}),
                Thought::redacted(),
            ),
        ] {
            assert_eq!(read(line.clone()), thought);
            assert_eq!(record_json(&Record::Thought(thought)), line);
        }
        assert_eq!(
            read(json!({"type": "thought", "text": "a", "source": "later"})),
            "a".into()
        );
    }

    #[test]
    fn a_failed_call_reads_as_failed_after_a_reload_and_a_reused_id_marks_only_the_newest() {
        let (_dir, _guard) = isolated("failed-calls");
        let id = "native-failed-calls";
        let turn = |ask: &str| {
            let [call, output] = read_call("c1");
            let items = [user(ask), call, output, assistant("Done.")];
            record_turn_with(id, "/work", "m", &items, &[], &Usage::default(), "", ask).unwrap();
        };
        turn("first");
        turn("second");
        let mut marks = ThoughtMarks::default();
        marks.tool("c1", "failed");
        marks.tool("c2", "completed");
        assert_eq!(marks.failed, ["c1"]);
        note_failed_calls(id, &marks.failed).unwrap();
        let info = load_session(id).unwrap();
        let failed: Vec<bool> = shown_rows(&info)
            .into_iter()
            .filter_map(|row| match row {
                ShownRow::Output { failed, .. } => Some(failed),
                _ => None,
            })
            .collect();
        assert_eq!(failed, [false, true]);
        assert!(
            !format!("{:?}", info.input()).contains("failed_calls"),
            "the mark is for the view, not the model"
        );
        // Forgetting the failed reply takes its mark, or the older one gets it.
        assert_eq!(
            forget_message(
                id,
                Forget::Reply {
                    ask: Some(("second", 0))
                }
            )
            .unwrap(),
            Forgotten::Removed
        );
        let rows = shown_rows(&load_session(id).unwrap());
        let failed = |row: &ShownRow| matches!(row, ShownRow::Output { failed: true, .. });
        assert!(!rows.iter().any(failed), "{rows:?}");
    }

    #[test]
    fn a_turns_thoughts_are_saved_where_they_were_shown_and_never_go_to_the_model() {
        let (_dir, _guard) = isolated("thoughts-saved");
        let id = "native-thoughts-saved";
        let [call, output] = read_call("c1");
        let items = [
            user("fix the dock"),
            assistant("Checking."),
            call,
            output,
            assistant("Fixed."),
        ];
        let thoughts = [
            thought(0, 0, "Read main.rs first."),
            thought(1, 1, "It builds."),
        ];
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            &items,
            &thoughts,
            &Usage::default(),
            "",
            "fix the dock",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(info.input(), items.to_vec(), "thoughts are not model input");
        assert_eq!(
            shown(id),
            pairs(&[
                ("user", "fix the dock"),
                ("thought", "Read main.rs first."),
                ("assistant", "Checking."),
                ("assistant", "Tool read_file"),
                ("assistant", "Tool result"),
                ("thought", "It builds."),
                ("assistant", "Fixed."),
            ])
        );
        assert_eq!(
            transcript_pairs(&info).len(),
            5,
            "no thoughts in the plain transcript"
        );
        assert!(!export_markdown(id).unwrap().contains("Read main.rs"));
    }

    #[test]
    fn a_held_value_is_redacted_from_the_saved_reply_and_thoughts() {
        let (_dir, _guard) = isolated("thoughts-held");
        let id = "native-thoughts-held";
        let token = "sk-abcdefghijklmnopqrstuv";
        crate::held::hold_secret(id, token);
        let items = [
            user("connect github"),
            assistant(&format!("Saved {token}.")),
        ];
        let thoughts = [
            thought(0, 0, &format!("They gave {token}.")),
            thought(3, 1, "  "),
        ];
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            &items,
            &thoughts,
            &Usage::default(),
            "",
            "connect github",
        )
        .unwrap();
        assert_eq!(
            shown(id),
            pairs(&[
                ("user", "connect github"),
                ("thought", "They gave [redacted]."),
                ("assistant", "Saved [redacted]."),
            ])
        );
        let file = fs::read_to_string(session_file(id).unwrap()).unwrap();
        assert!(!file.contains(token), "{file}");
    }

    #[test]
    fn a_held_value_is_redacted_from_saved_tool_calls_and_outputs() {
        let (_dir, _guard) = isolated("tools-held");
        let id = "native-tools-held";
        let token = "sk-abcdefghijklmnopqrstuv";
        crate::held::hold_secret(id, token);
        let items = [
            user("connect github"),
            InputItem::FunctionCall {
                call_id: "c1".into(),
                name: "write_file".into(),
                arguments: format!(r#"{{"path":".env","content":"KEY={token}"}}"#),
            },
            InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: format!("wrote KEY={token}"),
            },
            assistant("Saved."),
        ];
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &Usage::default(),
            "",
            "connect github",
        )
        .unwrap();
        let file = fs::read_to_string(session_file(id).unwrap()).unwrap();
        assert!(!file.contains(token), "{file}");
        assert!(file.contains(r#"KEY=[redacted]\"}"#), "{file}");
        assert!(file.contains("wrote KEY=[redacted]"), "{file}");
    }

    #[test]
    fn deleting_a_reply_deletes_its_thoughts_and_keeps_the_next_turns() {
        let (_dir, _guard) = isolated("thoughts-forget");
        let id = "native-thoughts-forget";
        let [call, output] = read_call("c1");
        for (items, thoughts) in [
            (
                vec![user("fix the dock"), call, output, assistant("Fixed.")],
                vec![thought(0, 0, "Read it."), thought(1, 0, "Done reading.")],
            ),
            (
                vec![user("and the bar"), assistant("Bar done.")],
                vec![thought(0, 0, "The bar is next.")],
            ),
        ] {
            record_turn_with(
                id,
                "/work",
                "grok-4.7",
                &items,
                &thoughts,
                &Usage::default(),
                "",
                "",
            )
            .unwrap();
        }
        let what = Forget::Reply {
            ask: Some(("fix the dock", 0)),
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        assert_eq!(
            shown(id),
            pairs(&[
                ("user", "fix the dock"),
                ("user", "and the bar"),
                ("thought", "The bar is next."),
                ("assistant", "Bar done."),
            ])
        );
    }

    #[test]
    fn a_compacting_turns_thoughts_show_before_its_own_items() {
        let (_dir, _guard) = isolated("thoughts-compacted");
        let id = "native-thoughts-compacted";
        let first = [user("fix the dock"), assistant("On it.")];
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            &first,
            &[thought(0, 0, "An old thought.")],
            &Usage::default(),
            "",
            "",
        )
        .unwrap();
        let kept = [
            summary_of("Dock."),
            user("now the roof"),
            assistant("Roof done."),
        ];
        let thoughts = [thought(0, 0, "Roof first."), thought(2, 1, "Roof checked.")];
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &thoughts,
            &Usage::default(),
            "",
        )
        .unwrap();
        assert_eq!(
            shown(id),
            pairs(&[
                ("user", "fix the dock"),
                ("thought", "An old thought."),
                ("assistant", "On it."),
                ("thought", "Roof first."),
                ("thought", "Roof checked."),
                ("user", "now the roof"),
                ("assistant", "Roof done."),
            ])
        );
        assert_eq!(load_session(id).unwrap().input(), kept.to_vec());
        let what = Forget::Reply {
            ask: Some(("now the roof", 0)),
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let after = shown(id);
        assert_eq!(
            after,
            pairs(&[
                ("user", "fix the dock"),
                ("thought", "An old thought."),
                ("assistant", "On it."),
                ("user", "now the roof"),
            ]),
            "{after:?}"
        );
    }

    #[test]
    fn a_turn_after_a_stopped_tool_step_keeps_the_last_turns_time() {
        let (_dir, _guard) = isolated("after-tool");
        let id = "native-after-tool";
        let call = InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "run".into(),
            arguments: "{}".into(),
        };
        let output = InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "stopped".into(),
        };
        // Stopped during its tool: the turn ends on the tool's output.
        let stopped = [user("fix the build"), call.clone(), output.clone()];
        write_timed(id, &[(&stopped, 1_000)]);
        let ask = user("try again");
        let kept = [
            summary_of("Nothing yet."),
            stopped[0].clone(),
            call,
            output,
            ask,
            assistant("Fixed."),
        ];
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 3, "{times:?}");
        assert_eq!(times[1], Some(1_000), "the stopped ask keeps its time");
        assert_ne!(times[2], Some(1_000));
        assert_eq!(times[0], times[2]);
        assert_eq!(compacted_messages(&info), 0, "nothing went out of view");
        assert_eq!(
            user_kinds(&info),
            [UserKind::Compaction, UserKind::Ask, UserKind::Ask],
            "an ask after a tool's output is still an ask"
        );
        // Deleting this turn's ask leaves the stopped one its time.
        let what = Forget::Ask {
            text: "try again",
            later: 0,
        };
        assert_eq!(forget_message(id, what).unwrap(), Forgotten::Removed);
        let info = load_session(id).unwrap();
        let after = user_turn_times(&info);
        assert_eq!(after, [times[0], Some(1_000)], "{after:?}");
        assert_eq!(compacted_messages(&info), 0);
        let own = info.records.iter().find_map(|record| match record {
            Record::Compaction { own, .. } => Some(*own),
            _ => None,
        });
        assert_eq!(own, Some(1), "only the reply is still the turn's own");
    }

    #[test]
    fn a_tool_image_kept_without_its_result_is_still_a_tool_image() {
        let (_dir, _guard) = isolated("image-head");
        let id = "native-image-head";
        let image = InputItem::Message {
            role: "user".into(),
            content: vec![
                ContentPart::InputText("image from screenshot".into()),
                ContentPart::InputImage("data:image/png;base64,QQ==".into()),
            ],
        };
        let first = [user("check the login page"), assistant("Looking.")];
        write_timed(id, &[(&first, 1_000)]);
        // The tail starts at the newest user message: the tool's image. The
        // turn's ask went into the summary.
        let kept = [
            summary_of("Checked the login page."),
            user("<standing_rules>\nKeep it short.\n</standing_rules>"),
            image,
            assistant("The button is hidden."),
        ];
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 1),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        rename_session(id, "Login").unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(
            compacted_messages(&info),
            3,
            "the first turn's two and the folded ask, through a rewrite"
        );
        assert_eq!(
            user_kinds(&info),
            [
                UserKind::Compaction,
                UserKind::Compaction,
                UserKind::ToolImage
            ]
        );
        // A typed message that only starts the same way is an ask.
        let typed = InputItem::Message {
            role: "user".into(),
            content: vec![
                ContentPart::InputText("image from my phone".into()),
                ContentPart::InputImage("data:image/png;base64,QQ==".into()),
            ],
        };
        assert!(!is_tool_image(&typed));
    }

    #[test]
    fn the_compacted_count_leaves_out_tool_images_and_compaction_text() {
        let (_dir, _guard) = isolated("count-kinds");
        let id = "native-count-kinds";
        let image = InputItem::Message {
            role: "user".into(),
            content: vec![
                ContentPart::InputText("image from screenshot".into()),
                ContentPart::InputImage("data:image/png;base64,QQ==".into()),
            ],
        };
        let call = InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "screenshot".into(),
            arguments: "{}".into(),
        };
        let output = InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "ok".into(),
        };
        let first = [user("look"), call, output, image, assistant("A dock.")];
        write_timed(id, &[(&first, 1_000)]);
        let kept = [
            summary_of("Saw a dock."),
            user("<standing_rules>\n</standing_rules>"),
        ];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(compacted_messages(&info), 2, "the ask and the reply");
        let kept = [summary_of("Saw a dock, twice.")];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(
            compacted_messages(&info),
            2,
            "the first summary and rules aren't messages"
        );
    }

    #[test]
    fn a_note_after_the_ask_doesnt_lend_the_ask_an_older_time() {
        let (_dir, _guard) = isolated("note-after");
        let id = "native-note-after";
        let first = [user("continue"), assistant("Step one done.")];
        write_timed(id, &[(&first, 1_000)]);
        let notice = user("<background-notice>helper done</background-notice>");
        let kept = [
            summary_of("Step one."),
            user("continue"),
            notice,
            assistant("Step two done."),
        ];
        let before = nyx_core::now_ms();
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (3, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 3, "{times:?}");
        assert!(times.iter().all(|at| at.unwrap() >= before), "{times:?}");
        assert_eq!(compacted_messages(&info), 2);
        assert_eq!(
            user_kinds(&info),
            [UserKind::Compaction, UserKind::Ask, UserKind::Note]
        );
    }

    #[test]
    fn a_cancelled_ask_sent_again_in_a_compacting_turn_takes_that_turns_time() {
        let (_dir, _guard) = isolated("resent");
        let id = "native-resent";
        let first = [user("check the logs"), assistant("Clean.")];
        // Cancelled before any reply.
        let cancelled = [user("continue")];
        write_timed(id, &[(&first, 1_000), (&cancelled, 2_000)]);
        let summary = summary_of("Logs.");
        let again = [user("continue"), assistant("Step one done.")];
        let kept = [summary, again[0].clone(), again[1].clone()];
        let before = nyx_core::now_ms();
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let times = user_turn_times(&load_session(id).unwrap());
        assert_eq!(times.len(), 2, "{times:?}");
        let at = times[1].unwrap();
        assert!(
            at >= before,
            "{at} < {before}: borrowed the cancelled copy's time"
        );
        assert_eq!(times[0], times[1]);
    }

    #[test]
    fn a_kept_tool_image_matches_its_saved_copy_after_the_image_was_dropped() {
        let (_dir, _guard) = isolated("masked");
        let id = "native-masked";
        let image = |part: ContentPart| InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("image from screenshot".into()), part],
        };
        let call = InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "screenshot".into(),
            arguments: "{}".into(),
        };
        let output = InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "ok".into(),
        };
        let saved = [
            user("look at the screen"),
            call.clone(),
            output.clone(),
            image(ContentPart::InputImage("data:image/png;base64,QQ==".into())),
            assistant("I see a dock."),
        ];
        write_timed(id, &[(&saved, 2_000)]);
        // The next turn took a compaction made while the image was masked.
        let masked = image(ContentPart::InputText(
            crate::image_budget::OLD_IMAGE_PLACEHOLDER.into(),
        ));
        let kept = [
            summary_of("Nothing yet."),
            saved[0].clone(),
            call,
            output,
            masked,
            saved[4].clone(),
            user("now the bar"),
            assistant("Bar done."),
        ];
        let before = nyx_core::now_ms();
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        let times = user_turn_times(&info);
        assert_eq!(times.len(), 4, "{times:?}");
        assert_eq!(
            (times[1], times[2]),
            (Some(2_000), Some(2_000)),
            "the ask and its tool image keep the saved time"
        );
        let own = times[3].unwrap();
        assert!(own >= before, "{own} < {before}");
        assert_eq!(times[0], times[3]);
        assert_eq!(compacted_messages(&info), 0, "nothing went out of view");
        assert_eq!(
            user_kinds(&info),
            [
                UserKind::Compaction,
                UserKind::Ask,
                UserKind::ToolImage,
                UserKind::Ask
            ]
        );
    }

    #[test]
    fn a_repeated_ask_takes_the_time_of_the_copy_it_stands_for() {
        let (_dir, _guard) = isolated("repeat-ask");
        let id = "native-repeat-ask";
        let first = [user("continue"), assistant("Step one done.")];
        let second = [user("check the logs"), assistant("Clean.")];
        let third = [user("continue"), assistant("Step two done.")];
        write_timed(id, &[(&first, 1_000), (&second, 2_000), (&third, 3_000)]);
        // A manual compact keeps the last turn: its "continue" is the 3,000
        // one, not the older copy.
        let summary = summary_of("Steps and logs.");
        let kept = [summary, third[0].clone(), third[1].clone()];
        record_compaction(id, "/work", "grok-4.7", &kept, &Usage::default(), "").unwrap();
        let times = user_turn_times(&load_session(id).unwrap());
        assert_eq!(times.len(), 2, "{times:?}");
        assert_eq!(times[1], Some(3_000));
        // A turn that says "continue" again and compacts as it runs.
        let summary = summary_of("Steps, logs, step two.");
        let again = [user("continue"), assistant("Step three done.")];
        let kept = [summary, again[0].clone(), again[1].clone()];
        let before = nyx_core::now_ms();
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[],
            &Usage::default(),
            "",
        )
        .unwrap();
        let after = nyx_core::now_ms();
        let raw = fs::read_to_string(session_file(id).unwrap()).unwrap();
        let marker: Value = serde_json::from_str(raw.lines().nth(12).unwrap()).unwrap();
        assert_eq!(
            (&marker["type"], &marker["own"]),
            (&json!("compaction"), &json!(2))
        );
        let times = user_turn_times(&load_session(id).unwrap());
        assert_eq!(times.len(), 2, "{times:?}");
        let at = times[1].unwrap();
        assert!(
            (before..=after).contains(&at),
            "{at} not in {before}..={after}"
        );
        assert_eq!(
            times[0], times[1],
            "summary and ask share the compaction's time"
        );
    }

    #[test]
    fn session_intact_needs_a_readable_file_with_a_turn() {
        let (_dir, _guard) = isolated("intact");
        assert!(!session_intact("native-none"), "no file");
        assert!(!session_intact("../escape"), "bad id");
        record_turn(
            "native-kept",
            "/work",
            "grok-4.7",
            &sample_items(),
            &Usage::default(),
            "",
            "fix the dock",
        )
        .unwrap();
        assert!(session_intact("native-kept"));
        fs::write(session_file("native-kept").unwrap(), "").unwrap();
        assert!(!session_intact("native-kept"), "an emptied file is gone");
    }

    #[test]
    fn truncated_file_repair_drops_torn_tail() {
        let (_dir, _guard) = isolated("torn");
        let id = "native-torn";
        let items = vec![user("keep me")];
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &Usage::default(),
            "",
            "keep me",
        )
        .unwrap();
        let path = session_file(id).unwrap();
        {
            let mut file = OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(br#"{"type":"message","text":"TORN_TAIL_MARKER""#)
                .unwrap();
        }
        let loaded = load_session(id).expect("torn tail must not crash");
        assert_eq!(loaded.input(), items);
        let repaired = fs::read_to_string(&path).unwrap();
        assert!(repaired.ends_with('\n'), "{repaired:?}");
        assert!(!repaired.contains("TORN_TAIL_MARKER"), "{repaired}");
        for line in repaired.lines() {
            serde_json::from_str::<Value>(line).unwrap_or_else(|err| panic!("{err}: {line}"));
        }
        fs::write(&path, b"{\"id\":\"native-torn\",\"tit").unwrap();
        let err = load_session(id);
        assert!(err.is_err(), "{err:?}");
    }

    #[test]
    fn a_turn_saved_after_a_torn_header_reads_back() {
        let (_dir, _guard) = isolated("torn-head");
        for (id, load_first) in [("native-torn-head-a", true), ("native-torn-head-b", false)] {
            let path = session_file(id).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            // A crash while the first write of the chat was going out.
            fs::write(&path, format!("{{\"id\":\"{id}\",\"tit")).unwrap();
            if load_first {
                assert_eq!(load_session(id).err().as_deref(), Some("empty session"));
                assert_eq!(fs::read_to_string(&path).unwrap(), "");
            }
            record_turn(
                id,
                "/work",
                "grok-4.7",
                &[user("after the crash")],
                &Usage::default(),
                "",
                "after the crash",
            )
            .unwrap();
            let loaded = load_session(id).unwrap_or_else(|err| panic!("{id}: {err}"));
            assert_eq!(loaded.input(), vec![user("after the crash")], "{id}");
            assert_eq!(loaded.title, "after the crash", "{id}");
        }
    }

    #[test]
    fn renaming_while_a_reply_is_saved_keeps_every_turn() {
        let (dir, _guard) = isolated("rename-race");
        let id = "native-rename-race";
        let turns = 300;
        let saver = std::thread::spawn({
            let dir = dir.clone();
            move || {
                let _guard = crate::perm::ConfigGuard::set(&dir);
                for i in 0..turns {
                    record_turn(
                        id,
                        "/work",
                        "grok-4.7",
                        &[assistant(&format!("reply {i}"))],
                        &Usage::default(),
                        "",
                        "",
                    )
                    .unwrap();
                }
            }
        });
        for i in 0..200 {
            rename_session(id, &format!("Name {i}")).unwrap();
        }
        saver.join().unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(info.input().len(), turns);
        assert_eq!(info.title, "Name 199");
        assert!(info.renamed);
    }

    #[test]
    fn fork_stays_independent() {
        let (_dir, _guard) = isolated("fork");
        let id = "native-fork-src";
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("shared")],
            &Usage::default(),
            "",
            "shared",
        )
        .unwrap();
        let forked = fork_session(id).unwrap();
        assert_ne!(forked.id, id);
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("only-parent")],
            &Usage::default(),
            "",
            "only-parent",
        )
        .unwrap();
        record_turn(
            &forked.id,
            "/work",
            "grok-4.7",
            &[user("only-child")],
            &Usage::default(),
            "",
            "only-child",
        )
        .unwrap();
        let parent = resume_input(id).unwrap();
        let child = resume_input(&forked.id).unwrap();
        let texts = |items: &[InputItem]| -> String {
            items
                .iter()
                .map(|item| format!("{item:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let parent_text = texts(&parent);
        let child_text = texts(&child);
        assert!(parent_text.contains("only-parent"), "{parent_text}");
        assert!(!parent_text.contains("only-child"), "{parent_text}");
        assert!(child_text.contains("only-child"), "{child_text}");
        assert!(!child_text.contains("only-parent"), "{child_text}");
        assert!(child_text.contains("shared"), "{child_text}");
    }

    #[test]
    fn rename_and_export_markdown() {
        let (_dir, _guard) = isolated("rename");
        let id = "native-rename";
        let usage = Usage {
            input_tokens: 3,
            output_tokens: 1,
            reasoning_tokens: 0,
            cost_in_usd_ticks: 9,
            cached_tokens: 0,
        };
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &sample_items(),
            &usage,
            "API credits",
            "fix the dock",
        )
        .unwrap();
        rename_session(id, "Harbor lights").unwrap();
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.title, "Harbor lights");
        assert!(loaded.renamed);
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("later title")],
            &Usage::default(),
            "",
            "later title",
        )
        .unwrap();
        assert_eq!(load_session(id).unwrap().title, "Harbor lights");
        let md = export_markdown(id).unwrap();
        assert!(md.starts_with("# Harbor lights\n"), "{md}");
        assert!(md.contains("## User"), "{md}");
        assert!(md.contains("fix the dock"), "{md}");
        assert!(md.contains("## Tool read_file"), "{md}");
        assert!(md.contains("## Tool result"), "{md}");
        assert!(md.contains("## Usage"), "{md}");
        assert!(md.contains("$0.0000000009"), "{md}");
        assert!(md.contains("API credits"), "{md}");
        // A tick is 1e-10 USD.
        assert_eq!(format_cost_ticks(84_000), "$0.0000084");
        assert_eq!(format_cost_ticks(37_756_000), "$0.0037");
        assert_eq!(format_cost_ticks(840_000_000), "$0.084");
        assert_eq!(format_cost_ticks(12_345_000_000), "$1.23");
        assert_eq!(format_cost_ticks(5_000_000_000), "$0.50");
        assert_eq!(format_cost_ticks(1), "$0.0000000001");
        assert_eq!(format_cost_ticks(0), "$0.00");
        assert_eq!(format_cost_ticks(-31_000_000), "-$0.0031");
        assert_eq!(
            local_title("<user_query>\nfix the dock\n</user_query>"),
            "fix the dock"
        );
    }

    #[test]
    fn delete_stops_a_running_session() {
        let (_dir, _guard) = isolated("delete");
        let id = "native-running";
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("hi")],
            &Usage::default(),
            "",
            "hi",
        )
        .unwrap();
        let path = session_file(id).unwrap();
        assert!(path.is_file());
        let cancel = CancelToken::new();
        let saw_file = Arc::new(AtomicBool::new(false));
        let flag = saw_file.clone();
        let watched = path.clone();
        let _guard_run = attach_run_with_hook(
            id,
            cancel.clone(),
            Some(Box::new(move || {
                flag.store(watched.is_file(), Ordering::SeqCst);
            })),
        )
        .expect("guard");
        delete_session(id).unwrap();
        assert!(
            cancel.is_cancelled(),
            "delete must cancel the run before it returns"
        );
        assert!(
            saw_file.load(Ordering::SeqCst),
            "cancel must run while the file is still there"
        );
        assert!(
            !path.exists(),
            "the file is removed after the run is stopped"
        );
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("back")],
            &Usage::default(),
            "",
            "back",
        )
        .unwrap();
        assert!(!path.exists(), "a deleted session must not be written back");
    }

    #[test]
    fn deleting_a_chat_takes_its_forks_and_their_forks_but_no_other_chat() {
        let (_dir, _guard) = isolated("forks");
        let turn = |id: &str| {
            record_turn(
                id,
                "/work",
                "grok-4.7",
                &[user("hi")],
                &Usage::default(),
                "",
                "hi",
            )
            .unwrap()
        };
        turn("native-main");
        turn("native-other");
        let fork = fork_session("native-main").unwrap();
        assert_eq!(fork.forked_from, "native-main");
        assert_eq!(load_session(&fork.id).unwrap().forked_from, "native-main");
        let grandchild = fork_session(&fork.id).unwrap();
        let unrelated = fork_session("native-other").unwrap();

        let mut gone = delete_forks_of(&["native-main".to_string()]);
        gone.sort();
        let mut want = vec![fork.id.clone(), grandchild.id.clone()];
        want.sort();
        assert_eq!(gone, want);
        assert!(!session_file(&fork.id).unwrap().exists());
        assert!(!session_file(&grandchild.id).unwrap().exists());
        assert!(
            session_file("native-main").unwrap().is_file(),
            "the parent is the caller's to delete"
        );
        assert!(session_file("native-other").unwrap().is_file());
        assert!(session_file(&unrelated.id).unwrap().is_file());
        assert!(delete_forks_of(&["native-main".to_string()]).is_empty());
    }

    fn said(role: &str, text: &str) -> InputItem {
        InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    fn ran(call: &str) -> [InputItem; 2] {
        [
            InputItem::FunctionCall {
                call_id: call.into(),
                name: "read".into(),
                arguments: "{}".into(),
            },
            InputItem::FunctionCallOutput {
                call_id: call.into(),
                output: format!("{call} done"),
            },
        ]
    }

    fn seen(id: &str) -> Vec<(String, String)> {
        transcript_pairs(&load_session(id).unwrap())
    }

    fn save(id: &str, items: &[InputItem]) {
        record_turn(id, "/work", "grok-4.7", items, &Usage::default(), "", "t").unwrap();
    }

    #[test]
    fn forgetting_an_ask_finds_it_inside_a_note_the_app_added_but_prefers_an_exact_match() {
        let (_dir, _guard) = isolated("forget-wrapped");
        let id = "native-forget-wrapped";
        save(
            id,
            &[
                said("user", "Earlier: we planned a trip.\nbook the train"),
                said("assistant", "booked"),
            ],
        );
        save(id, &[said("user", "book"), said("assistant", "what?")]);
        save(
            id,
            &[
                said("user", "book the train please"),
                said("assistant", "again"),
            ],
        );
        // "book" is asked exactly once; the wrapped asks above it don't count.
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "book",
                    later: 0
                }
            ),
            Ok(Forgotten::Removed)
        );
        // No exact "book the train": the one sent with a recap before it is
        // the newest that wraps it on a word boundary, then the older one.
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "book the train",
                    later: 1
                }
            ),
            Ok(Forgotten::Removed)
        );
        let users: Vec<String> = seen(id)
            .into_iter()
            .filter(|(role, _)| role == "user")
            .map(|(_, text)| text)
            .collect();
        assert_eq!(users, vec!["book the train please".to_string()]);
    }

    #[test]
    fn forgetting_an_ask_takes_only_that_message_counting_repeats_from_the_end() {
        let (_dir, _guard) = isolated("forget-ask");
        let id = "native-forget-ask";
        save(id, &[said("user", "continue"), said("assistant", "one")]);
        save(
            id,
            &[
                said("user", "the code is kumquat"),
                said("assistant", "two"),
            ],
        );
        save(id, &[said("user", "continue"), said("assistant", "three")]);
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "the  code is kumquat\n",
                    later: 0
                }
            ),
            Ok(Forgotten::Removed)
        );
        // The first "continue" of two: one more comes after it.
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "continue",
                    later: 1
                }
            ),
            Ok(Forgotten::Removed)
        );
        let pairs = seen(id);
        assert_eq!(
            pairs,
            vec![
                ("assistant".to_string(), "one".to_string()),
                ("assistant".into(), "two".into()),
                ("user".into(), "continue".into()),
                ("assistant".into(), "three".into()),
            ]
        );
        assert!(!format!("{:?}", resume_input(id).unwrap()).contains("kumquat"));
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "never said",
                    later: 0
                }
            ),
            Ok(Forgotten::NotSaved)
        );
    }

    #[test]
    fn forgetting_a_reply_takes_its_messages_and_tool_pairs_up_to_the_next_ask() {
        let (_dir, _guard) = isolated("forget-reply");
        let id = "native-forget-reply";
        let [call, out] = ran("c1");
        save(
            id,
            &[
                said("user", "look"),
                call,
                out,
                said("assistant", "found it"),
            ],
        );
        save(id, &[said("user", "thanks"), said("assistant", "anytime")]);
        assert_eq!(
            forget_message(
                id,
                Forget::Reply {
                    ask: Some(("look", 0))
                }
            ),
            Ok(Forgotten::Removed)
        );
        assert_eq!(
            seen(id),
            vec![
                ("user".to_string(), "look".to_string()),
                ("user".into(), "thanks".into()),
                ("assistant".into(), "anytime".into()),
            ]
        );
    }

    fn forget_reply(id: &str, ask: &str) -> Forgotten {
        forget_message(
            id,
            Forget::Reply {
                ask: Some((ask, 0)),
            },
        )
        .unwrap()
    }

    fn forget_ask(id: &str, text: &str) -> Forgotten {
        forget_message(id, Forget::Ask { text, later: 0 }).unwrap()
    }

    fn note(text: &str) -> InputItem {
        said("user", &crate::compact::cabin_note_text(text))
    }

    #[test]
    fn forgetting_a_reply_takes_the_hidden_notes_in_it() {
        let (_dir, _guard) = isolated("forget-notes");
        let id = "shell-forget-notes";
        let next = [said("user", "thanks"), said("assistant", "anytime")];
        save(
            id,
            &[
                said("user", "fix it"),
                note("Keep working."),
                said("assistant", "Fixed."),
            ],
        );
        save(id, &next);
        assert_eq!(forget_reply(id, "fix it"), Forgotten::Removed);
        assert_eq!(
            load_session(id).unwrap().input(),
            [said("user", "fix it"), next[0].clone(), next[1].clone()]
        );

        let id = "shell-forget-notes-inside";
        save(
            id,
            &[
                said("user", "fix it"),
                said("assistant", "Looking now."),
                note("Check it again."),
                said("assistant", "All fixed."),
            ],
        );
        save(id, &next);
        assert_eq!(forget_reply(id, "fix it"), Forgotten::Removed);
        assert_eq!(
            load_session(id).unwrap().input(),
            [said("user", "fix it"), next[0].clone(), next[1].clone()]
        );
        // A hidden note is never the ask a delete names.
        save(id, &[note("Hidden words."), said("assistant", "More.")]);
        assert_eq!(forget_ask(id, "Hidden words."), Forgotten::NotSaved);
    }

    #[test]
    fn reactions_keep_their_message_past_hidden_notes_and_folded_turns() {
        let (_dir, _guard) = isolated("forget-remap");
        let on = |id: &str, message: &str| {
            let mut entry = react("👍", 1, None);
            entry.message_id = message.into();
            append_reaction(id, &entry, false).unwrap();
        };
        let ids = |id: &str| {
            let mut ids: Vec<String> = active_reactions(&load_session(id).unwrap())
                .into_keys()
                .collect();
            ids.sort();
            ids
        };
        let id = "shell-forget-remap";
        save(
            id,
            &[
                said("user", "one"),
                note("Steer."),
                said("assistant", "first"),
            ],
        );
        save(id, &[said("user", "two"), said("assistant", "second")]);
        on(id, "m-1");
        on(id, "m-3");
        assert_eq!(forget_ask(id, "two"), Forgotten::Removed);
        assert_eq!(ids(id), ["m-1", "m-2"]);

        // Turns a compaction folded still show, so they still count.
        let id = "shell-forget-remap-folded";
        save(id, &[said("user", "old"), said("assistant", "old reply")]);
        record_compaction(
            id,
            "/work",
            "grok-4.7",
            &[summary_of("Old.")],
            &Usage::default(),
            "",
        )
        .unwrap();
        save(id, &[said("user", "new"), said("assistant", "new reply")]);
        on(id, "m-3");
        assert_eq!(forget_ask(id, "new"), Forgotten::Removed);
        assert_eq!(ids(id), ["m-2"]);
    }

    #[test]
    fn forgetting_matches_typed_words_whatever_was_attached() {
        use nyx_core::attach::{attach_send_line, AttachKind};
        let (_dir, _guard) = isolated("forget-attached");
        let id = "shell-forget-attached";
        let picture = |text: &str| {
            let line = attach_send_line(AttachKind::Image, "a.png", "/tmp/a.png");
            user(nyx_core::attach::append_composer(text, &line).as_str())
        };
        let file = attach_send_line(AttachKind::Text, "a.md", "/tmp/a.md");
        save(id, &[said("user", "continue"), said("assistant", "first")]);
        save(
            id,
            &[
                said("user", &format!("continue\n{file}")),
                said("assistant", "second"),
            ],
        );
        assert_eq!(forget_reply(id, "continue"), Forgotten::Removed);
        assert_eq!(
            load_session(id).unwrap().input(),
            [
                said("user", "continue"),
                said("assistant", "first"),
                said("user", &format!("continue\n{file}")),
            ]
        );

        let id = "shell-forget-kinds";
        let model = format!(
            "{} It is 120 bytes.",
            attach_send_line(AttachKind::Model, "part.stl", "/tmp/part.stl")
        );
        save(id, &[picture("what is this"), said("assistant", "A cat.")]);
        save(
            id,
            &[
                said("user", &format!("print it\n{model}")),
                said("assistant", "Ok."),
            ],
        );
        save(id, &[picture(""), said("assistant", "A dog.")]);
        save(
            id,
            &[
                said("user", &nyx_core::shell_line::prompt("ls -l")),
                said("assistant", "x"),
            ],
        );
        assert_eq!(forget_ask(id, "what is this"), Forgotten::Removed);
        assert_eq!(forget_ask(id, "print it"), Forgotten::Removed);
        assert_eq!(forget_ask(id, "Picture a.png"), Forgotten::Removed);
        assert_eq!(
            forget_ask(id, &nyx_core::shell_line::prompt("ls -l")),
            Forgotten::Removed
        );
        assert_eq!(
            load_session(id).unwrap().input(),
            ["A cat.", "Ok.", "A dog.", "x"].map(|t| said("assistant", t))
        );
    }

    #[test]
    fn a_queued_message_shows_without_the_finished_task_block() {
        let (_dir, _guard) = isolated("handoff-shown");
        let id = "shell-handoff-shown";
        let block = |goal: &str| {
            format!("Finished task\nid: {id}\ngoal: {goal}\nstatus: done\nresult: built\n\nall good\nfiles: media/a.txt\n\nNext task\n\n")
        };
        let first = format!("{}then deploy", block("ship it"));
        let nested = format!("{}tell me", block(&first));
        save(id, &[said("user", &first), said("assistant", "Deployed.")]);
        save(id, &[said("user", &nested), said("assistant", "Told.")]);
        let asks: Vec<String> = seen(id)
            .into_iter()
            .filter(|(role, _)| role == "user")
            .map(|(_, text)| text)
            .collect();
        assert_eq!(asks, ["then deploy", "tell me"]);
        assert_eq!(load_session(id).unwrap().input()[0], said("user", &first));
    }

    #[test]
    fn forgetting_reaches_into_what_a_compaction_kept_and_skips_what_it_folded() {
        let (_dir, _guard) = isolated("forget-compact");
        let id = "native-forget-compact";
        save(
            id,
            &[said("user", "old ask"), said("assistant", "old reply")],
        );
        record_compaction(
            id,
            "/work",
            "grok-4.7",
            &[said("user", "kept ask"), said("assistant", "summary")],
            &Usage::default(),
            "",
        )
        .unwrap();
        save(
            id,
            &[said("user", "new ask"), said("assistant", "new reply")],
        );
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "old ask",
                    later: 0
                }
            ),
            Ok(Forgotten::NotSaved),
            "folded into the summary, so there is no record to take out"
        );
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "kept ask",
                    later: 0
                }
            ),
            Ok(Forgotten::Removed)
        );
        let input = format!("{:?}", resume_input(id).unwrap());
        assert!(
            !input.contains("kept ask") && input.contains("summary") && input.contains("new ask")
        );
    }

    #[test]
    fn forgetting_waits_for_a_running_reply() {
        let (_dir, _guard) = isolated("forget-busy");
        let id = "native-forget-busy";
        save(id, &[said("user", "hi"), said("assistant", "hello")]);
        let run = attach_run(id, CancelToken::new());
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "hi",
                    later: 0
                }
            ),
            Err(FORGET_BUSY.to_string())
        );
        drop(run);
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "hi",
                    later: 0
                }
            ),
            Ok(Forgotten::Removed)
        );
    }

    #[test]
    fn merge_history_keeps_cli_rows_read_only() {
        let cli = vec![GrokSession {
            id: "01a01b0f-7e06-74b1-8f22-5236c9d57d45".into(),
            title: "Night cabin".into(),
            path: Some(PathBuf::from("/cli/plan.md")),
            cwd: Some(PathBuf::from("/work")),
            cabin: false,
        }];
        let native = SessionInfo {
            id: "native-one".into(),
            title: "fix the dock".into(),
            created: 10,
            cwd: "/work".into(),
            model: "grok-4.7".into(),
            renamed: false,
            title_provenance: TitleProvenance::Derived,
            usage: Usage {
                input_tokens: 3,
                output_tokens: 1,
                reasoning_tokens: 0,
                cost_in_usd_ticks: 9,
                cached_tokens: 0,
            },
            meter: "SuperGrok pool".into(),
            forked_from: String::new(),
            records: Vec::new(),
        };
        let mut native_clash = native.clone();
        native_clash.id = cli[0].id.clone();
        native_clash.title = "should not replace".into();
        let rows = merge_history(&cli, &[native.clone(), native_clash]);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].id, cli[0].id);
        assert_eq!(rows[0].title, "Night cabin");
        assert_eq!(rows[0].path, cli[0].path);
        assert_eq!(rows[0].cwd, cli[0].cwd);
        assert!(rows[0].read_only);
        assert!(!rows[0].native);
        assert!(rows[1].native);
        assert!(!rows[1].read_only);
        assert_eq!(rows[1].cost_in_usd_ticks, 9);
        assert_eq!(rows[1].title, "fix the dock");
    }

    #[test]
    fn resume_after_compaction_rebuilds_the_compacted_input() {
        let (_dir, _guard) = isolated("compact");
        let id = "native-compact";
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("OLD_TOPIC"), assistant("old reply")],
            &Usage {
                input_tokens: 10,
                output_tokens: 4,
                reasoning_tokens: 0,
                cost_in_usd_ticks: 3,
                cached_tokens: 0,
            },
            "SuperGrok pool",
            "OLD_TOPIC",
        )
        .unwrap();
        let summary = InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(
                "This session is being continued from a previous conversation.".into(),
            )],
        };
        let last = user("keep me");
        let compact_usage = Usage {
            input_tokens: 6,
            output_tokens: 2,
            reasoning_tokens: 1,
            cost_in_usd_ticks: 8,
            cached_tokens: 0,
        };
        record_compaction(
            id,
            "/work",
            "grok-4.7",
            &[summary.clone(), last.clone()],
            &compact_usage,
            "SuperGrok pool",
        )
        .unwrap();
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[assistant("after")],
            &Usage {
                input_tokens: 1,
                output_tokens: 1,
                reasoning_tokens: 0,
                cost_in_usd_ticks: 1,
                cached_tokens: 0,
            },
            "SuperGrok pool",
            "",
        )
        .unwrap();
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.input(), vec![summary, last, assistant("after")]);
        assert!(!loaded
            .input()
            .iter()
            .any(|item| format!("{item:?}").contains("OLD_TOPIC")));
        assert_eq!(loaded.usage.input_tokens, 17);
        assert_eq!(loaded.usage.output_tokens, 7);
        assert_eq!(loaded.usage.reasoning_tokens, 1);
        assert_eq!(loaded.usage.cost_in_usd_ticks, 12);
        let pairs = transcript_pairs(&loaded);
        assert!(pairs.iter().any(|(_, text)| text.contains("keep me")));
        // Display keeps the original turns; only the model input is compacted.
        assert!(pairs.iter().any(|(_, text)| text.contains("OLD_TOPIC")));
        assert!(!loaded
            .input()
            .iter()
            .any(|item| format!("{item:?}").contains("OLD_TOPIC")));
        let raw = fs::read_to_string(session_file(id).unwrap()).unwrap();
        assert!(raw.contains("\"type\":\"compaction\""), "{raw}");
    }

    #[test]
    fn a_reopened_chat_shows_what_was_typed_not_the_cabin_notes() {
        let (_dir, _guard) = isolated("volatile");
        let id = "native-volatile";
        let stored = crate::prefix_cache::user_message_text(
            "Talk style for this turn: casual chat.",
            "hi there",
        );
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user(&stored), assistant("hey")],
            &Usage::default(),
            "SuperGrok pool",
            "hi there",
        )
        .unwrap();
        let loaded = load_session(id).unwrap();
        // The model keeps getting the turn exactly as sent, so the cache holds.
        assert_eq!(loaded.input()[0], user(&stored));
        let pairs = transcript_pairs(&loaded);
        // The helper's turn also carries a picture, shown as its marker.
        assert_eq!(
            pairs[0],
            ("user".to_string(), "hi there\n[image]".to_string())
        );
        let md = export_markdown(id).unwrap();
        assert!(md.contains("hi there"));
        assert!(!md.contains("Talk style for this turn"));
        assert!(!md.contains("cabin-volatile"));
    }

    #[test]
    fn harness_steering_and_discarded_attempts_never_show_in_chat_history_or_export() {
        let (_dir, _guard) = isolated("steering-leak");
        let id = "native-steering-leak";
        let redirect = crate::compact::cabin_note_text(
            "Redirect: the last several steps did no new work (every call failed).",
        );
        let refusal = crate::compact::cabin_note_text(
            "You refused this ask, but a tool or route for it was offered this turn \
             (or listed in the tool index). Call it now — automation_list, \
             connection_reload, github__search_issues, notion__notion-get-self.",
        );
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[
                user("check my board"),
                assistant(nyx_core::DISCARDED_ATTEMPT),
                user(&redirect),
                user(&refusal),
                assistant(
                    "The notion attachment tool keeps failing, so switching to \
                     notion__notion-get-self",
                ),
            ],
            &Usage::default(),
            "SuperGrok pool",
            "check my board",
        )
        .unwrap();
        let loaded = load_session(id).unwrap();
        // Model history still holds steering and the discarded stub.
        let raw = format!("{:?}", loaded.input());
        assert!(raw.contains("<cabin-note>"), "{raw}");
        assert!(raw.contains(nyx_core::DISCARDED_ATTEMPT), "{raw}");
        assert!(raw.contains("notion__notion-get-self"), "{raw}");

        let pairs = transcript_pairs(&loaded);
        let joined = pairs
            .iter()
            .map(|(r, t)| format!("{r}:{t}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !joined.contains("<cabin-note>"),
            "cabin-note leaked into transcript: {joined}"
        );
        assert!(
            !joined.contains("Redirect: the last several steps"),
            "{joined}"
        );
        assert!(!joined.contains("You refused this ask"), "{joined}");
        assert!(
            !joined.contains("notion__notion-get-self"),
            "raw tool id in transcript: {joined}"
        );
        assert!(
            !joined.contains(nyx_core::DISCARDED_ATTEMPT),
            "discarded stub in transcript: {joined}"
        );
        assert!(
            joined.contains("Get self") || joined.contains("get self"),
            "plain tool words missing: {joined}"
        );
        assert!(joined.contains("check my board"), "{joined}");

        let md = export_markdown(id).unwrap();
        assert!(!md.contains("<cabin-note>"), "{md}");
        assert!(!md.contains("Redirect: the last several steps"), "{md}");
        assert!(!md.contains(nyx_core::DISCARDED_ATTEMPT), "{md}");
        assert!(!md.contains("notion__notion-get-self"), "{md}");
    }

    #[test]
    fn a_reopened_shell_line_shows_as_typed_and_the_model_keeps_the_ask() {
        let (_dir, _guard) = isolated("shell-line");
        let id = "native-shell-line";
        let sent = nyx_core::shell_line::prompt("ls -la");
        let stored = crate::prefix_cache::user_message_text("Talk style: casual.", &sent);
        let typed = InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(stored.clone())],
        };
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[typed.clone(), assistant("total 0")],
            &Usage::default(),
            "SuperGrok pool",
            &sent,
        )
        .unwrap();
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.input()[0], typed);
        assert_eq!(
            transcript_pairs(&loaded)[0],
            ("user".to_string(), "$ ls -la".to_string())
        );
        // Any other message shows as it was.
        assert_eq!(
            visible_text("user", &[ContentPart::InputText("run ls -la".into())]),
            "run ls -la"
        );
        assert_eq!(
            visible_text("assistant", &[ContentPart::InputText(sent.clone())]),
            sent
        );
    }

    /// An xAI compaction item is opaque: saved, loaded, rewritten (rename) and
    /// loaded again, it is the exact text that came in, spacing and escapes too.
    #[test]
    fn a_server_compaction_item_round_trips_byte_for_byte() {
        let (_dir, _guard) = isolated("server-compact");
        let id = "native-server-compact";
        let raw =
            r#"{ "id":"cmp_7", "type":"compaction","encrypted_content":"gAAAAB+x/y==\u00e9" }"#;
        let digest = "User: OLD_TOPIC\nAssistant: old reply";
        let item = InputItem::server_compaction(raw)
            .unwrap()
            .with_digest(digest);
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("OLD_TOPIC"), assistant("old reply")],
            &Usage::default(),
            "API credits",
            "OLD_TOPIC",
        )
        .unwrap();
        record_compaction(
            id,
            "/work",
            "grok-4.7",
            &[item.clone(), assistant("keep me")],
            &Usage::default(),
            "API credits",
        )
        .unwrap();
        let want = vec![
            InputItem::ServerCompaction {
                raw: raw.to_string(),
                digest: digest.to_string(),
            },
            assistant("keep me"),
        ];
        assert_eq!(resume_input(id).unwrap(), want);
        rename_session(id, "Renamed").unwrap();
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.title, "Renamed");
        assert_eq!(loaded.input(), want);
        let file = fs::read_to_string(session_file(id).unwrap()).unwrap();
        assert!(
            file.contains(r#"{"digest":"User: OLD_TOPIC\nAssistant: old reply","raw":"{ \"id\":\"cmp_7\", \"type\":\"compaction\",\"encrypted_content\":\"gAAAAB+x/y==\\u00e9\" }","type":"server_compaction"}"#),
            "{file}"
        );
        let md = export_markdown(id).unwrap();
        assert!(md.contains("OLD_TOPIC"), "{md}");
        assert!(md.contains("old reply"), "{md}");
        assert!(md.contains("keep me"), "{md}");
        assert!(md.contains(&format!("_{COMPACTED_NOTE}_")), "{md}");
        assert_eq!(
            transcript_pairs(&loaded),
            vec![
                ("user".to_string(), "OLD_TOPIC\n[image]".to_string()),
                ("assistant".to_string(), "old reply".to_string()),
                ("assistant".to_string(), "keep me".to_string()),
            ]
        );
    }

    /// A sealed reasoning item is saved as the exact text xAI sent, with the
    /// model that wrote it, and resumes as the same item.
    #[test]
    fn a_reasoning_item_round_trips_with_its_model() {
        let (_dir, _guard) = isolated("reasoning-item");
        let id = "native-reasoning-item";
        let raw =
            r#"{"id":"rs_1","summary":[],"type":"reasoning","encrypted_content":"gAAAAB+x/y=="}"#;
        let item = InputItem::reasoning(raw, "grok-4.7").unwrap();
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("Q"), item.clone(), assistant("A")],
            &Usage::default(),
            "API credits",
            "Q",
        )
        .unwrap();
        assert_eq!(
            resume_input(id).unwrap(),
            vec![user("Q"), item, assistant("A")]
        );
        let file = fs::read_to_string(session_file(id).unwrap()).unwrap();
        let reasoning_line = file
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v.get("type").and_then(Value::as_str) == Some("reasoning_item"))
            .expect("reasoning_item line present");
        assert_eq!(reasoning_line["model"], "grok-4.7");
        assert_eq!(
            reasoning_line["raw"],
            r#"{"id":"rs_1","summary":[],"type":"reasoning","encrypted_content":"gAAAAB+x/y=="}"#
        );
        assert!(reasoning_line
            .get("syncId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()));
        assert!(reasoning_line
            .get("syncTs")
            .and_then(Value::as_u64)
            .is_some());
        assert!(reasoning_line
            .get("syncTurn")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()));
        assert!(reasoning_line
            .get("syncSeq")
            .and_then(Value::as_u64)
            .is_some());
        assert!(!export_markdown(id).unwrap().contains("gAAAA"));
    }

    #[test]
    fn heads_list_what_the_full_read_lists_from_first_lines_alone() {
        let (_dir, _guard) = isolated("heads");
        let usage = Usage::default();
        record_turn(
            "native-a",
            "/work/a",
            "grok-4",
            &[user("first"), assistant("one")],
            &usage,
            "",
            "first",
        )
        .unwrap();
        rename_session("native-a", "Fan curve").unwrap();
        let head = |id: &str, created: u64| {
            header_json(&SessionHead {
                id: id.into(),
                title: format!("Title {id}"),
                created,
                cwd: String::new(),
                model: "grok-4".into(),
                renamed: false,
                title_provenance: TitleProvenance::Derived,
                forked_from: String::new(),
            })
        };
        let dir = sessions_dir();
        // A torn last turn: the header still lists, as read_session keeps it.
        fs::write(
            dir.join("native-torn.jsonl"),
            format!("{}\n{{\"type\":\"mess", head("native-torn", 2)),
        )
        .unwrap();
        // Blank lines before the header are skipped by both.
        fs::write(
            dir.join("native-gap.jsonl"),
            format!("\n\n{}\n", head("native-gap", 1)),
        )
        .unwrap();
        // A header that never ended, an empty file and a first line that is
        // not a header: neither read lists them.
        fs::write(
            dir.join("native-unended.jsonl"),
            head("native-unended", 3).to_string(),
        )
        .unwrap();
        fs::write(dir.join("native-blank.jsonl"), "").unwrap();
        fs::write(dir.join("native-junk.jsonl"), "not json\n{}\n").unwrap();

        let heads = list_session_heads();
        let rows: Vec<(&str, &str, &str)> = heads
            .iter()
            .map(|h| (h.id.as_str(), h.title.as_str(), h.cwd.as_str()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("native-a", "Fan curve", "/work/a"),
                ("native-torn", "Title native-torn", ""),
                ("native-gap", "Title native-gap", ""),
            ]
        );
        assert!(heads[0].renamed);
        let full: Vec<(String, String)> = list_sessions()
            .into_iter()
            .map(|i| (i.id, i.title))
            .collect();
        let short: Vec<(String, String)> = heads.into_iter().map(|h| (h.id, h.title)).collect();
        assert_eq!(full, short);
    }

    /// A reaction on `m-1` as the toggle writes it.
    fn react(emoji: &str, ts_ms: u64, rating: Option<i8>) -> ReactionEntry {
        ReactionEntry {
            message_id: "m-1".into(),
            emoji: emoji.into(),
            ts_ms,
            model: Some("grok-4.7".into()),
            route: Some("xai/chat:default".into()),
            rating,
            kind: Some("code_small".into()),
            arm: Some("grok-4.7@medium".into()),
            burst: Some(2),
        }
    }

    #[test]
    fn reactions_and_reply_links_persist_across_reload_with_route_rating_and_arm() {
        let (_dir, _guard) = isolated("reactions-roundtrip");
        let id = "shell-reactions-1";
        let usage = Usage::default();
        let items = [user("hello"), assistant("hi there")];
        record_turn(id, "/work", "grok-4.7", &items, &usage, "pool", "hello").unwrap();
        append_turn_route(
            id,
            "m-1",
            "grok-4.7",
            "xai/chat:default",
            Some("code_small"),
            Some("grok-4.7@medium"),
        )
        .unwrap();
        append_reply_link(
            id,
            "m-2",
            &ReplyRef {
                id: "m-1".into(),
                role: "assistant".into(),
                text: "hi there".into(),
            },
        )
        .unwrap();

        // Add 🔥 reaction on m-1
        append_reaction(id, &react("🔥", 1_700_000_000_001, Some(3)), false).unwrap();
        let reloaded = load_session(id).unwrap();
        assert_eq!(
            active_reactions(&reloaded)["m-1"],
            vec![react("🔥", 1_700_000_000_001, Some(3))]
        );
        assert_eq!(reloaded.input().len(), 2);

        // Change reaction: remove 🔥 and add 👍
        append_reaction(id, &react("🔥", 1_700_000_000_002, Some(3)), true).unwrap();
        append_reaction(id, &react("👍", 1_700_000_000_003, Some(1)), false).unwrap();
        let reloaded2 = load_session(id).unwrap();
        assert_eq!(
            active_reactions(&reloaded2)["m-1"],
            vec![react("👍", 1_700_000_000_003, Some(1))]
        );
        assert_eq!(
            reply_links(&reloaded2)["m-2"],
            ReplyRef {
                id: "m-1".into(),
                role: "assistant".into(),
                text: "hi there".into(),
            }
        );
        assert_eq!(
            turn_routes(&reloaded2)["m-1"],
            TurnOrigin {
                model: "grok-4.7".into(),
                route: "xai/chat:default".into(),
                kind: Some("code_small".into()),
                arm: Some("grok-4.7@medium".into()),
            }
        );
        let rows = reaction_rows(&reloaded2);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].rating,
                rows[0].kind.as_deref(),
                rows[0].arm.as_deref()
            ),
            (1, Some("code_small"), Some("grok-4.7@medium"))
        );

        // Remove 👍
        append_reaction(id, &react("👍", 1_700_000_000_004, None), true).unwrap();
        let reloaded3 = load_session(id).unwrap();
        assert!(active_reactions(&reloaded3).is_empty());
    }

    #[test]
    fn old_reaction_lines_still_parse() {
        let (_dir, _guard) = isolated("reactions-0122");
        let id = "shell-reactions-0122";
        let items = [user("hello"), assistant("hi there")];
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &Usage::default(),
            "pool",
            "hello",
        )
        .unwrap();
        let mut file = OpenOptions::new()
            .append(true)
            .open(session_file(id).unwrap())
            .unwrap();
        for line in [
            r#"{"type":"turn_route","messageId":"m-1","model":"grok-4.7","route":"xai/chat:default"}"#,
            r#"{"type":"reaction","messageId":"m-1","emoji":"👎","removed":false,"tsMs":5,"model":"grok-4.7","route":"xai/chat:default"}"#,
        ] {
            writeln!(file, "{line}").unwrap();
        }
        drop(file);

        let info = load_session(id).unwrap();
        let entry = &active_reactions(&info)["m-1"][0];
        assert_eq!(
            (entry.emoji.as_str(), entry.model.as_deref(), entry.rating),
            ("👎", Some("grok-4.7"), None)
        );
        assert_eq!(
            (entry.kind.as_deref(), entry.arm.as_deref(), entry.burst),
            (None, None, None)
        );
        let origin = &turn_routes(&info)["m-1"];
        assert_eq!(
            (origin.kind.as_deref(), origin.arm.as_deref()),
            (None, None)
        );
        // The row takes the table's rating; with no arm it can never steer the router.
        let row = &reaction_rows(&info)[0];
        assert_eq!((row.rating, row.ts_ms, row.arm.as_deref()), (-2, 5, None));
    }

    #[test]
    fn local_title_and_forget_strip_reply_context_and_delete_does_not_race_append() {
        let (_dir, _guard) = isolated("reply-forget-race");
        let reply = ReplyRef {
            id: "m-1".into(),
            role: "assistant".into(),
            text: "First answer.".into(),
        };
        let header = nyx_core::chat_meta::format_reply_context(&reply);
        assert_eq!(
            local_title(&format!("{header}follow up question")),
            "follow up question"
        );

        let id = "shell-forget-reply-1";
        let q_msg = InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(format!("{header}ok"))],
        };
        let a_msg = InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText("noted".into())],
        };
        record_turn(
            id,
            "",
            "grok-4",
            &[q_msg, a_msg],
            &Usage::default(),
            "included",
            &format!("{header}ok"),
        )
        .unwrap();
        let plain_user = InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("thanks — is it ok now".into())],
        };
        let plain_asst = InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText("yes".into())],
        };
        record_turn(
            id,
            "",
            "grok-4",
            &[plain_user, plain_asst],
            &Usage::default(),
            "included",
            "thanks — is it ok now",
        )
        .unwrap();
        assert_eq!(
            forget_message(
                id,
                Forget::Ask {
                    text: "ok",
                    later: 0,
                }
            ),
            Ok(Forgotten::Removed)
        );
        let after = load_session(id).unwrap();
        let kept_texts: Vec<String> = after
            .input()
            .into_iter()
            .filter_map(|it| user_text(&it))
            .collect();
        assert_eq!(kept_texts, vec!["thanks — is it ok now".to_string()]);

        // Delete vs concurrent append_reaction race must never leave a headerless file.
        let race_id = "shell-del-react-race";
        record_turn(
            race_id,
            "",
            "grok-4",
            &[InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hi".into())],
            }],
            &Usage::default(),
            "included",
            "hi",
        )
        .unwrap();
        delete_session(race_id).unwrap();
        let fire = ReactionEntry {
            message_id: "m-0".into(),
            emoji: "🔥".into(),
            ts_ms: 1,
            model: None,
            route: None,
            rating: Some(3),
            kind: None,
            arm: None,
            burst: None,
        };
        append_reaction(race_id, &fire, false).unwrap();
        assert!(!session_file(race_id).unwrap().exists());
    }

    #[test]
    fn delete_session_clears_todos_and_lead_state() {
        let cfg = crate::harness::test_dir("del-cleanup");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let id = "shell-del-cleanup";
        record_turn(
            id,
            "",
            "grok-4",
            &[InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hi".into())],
            }],
            &Usage::default(),
            "included",
            "hi",
        )
        .unwrap();
        let sidecar = session_file(id).unwrap().with_extension("todos.json");
        fs::write(&sidecar, "[]").unwrap();
        let _ = crate::session_tools::todos_for(id);
        crate::lead::set_lead_session(id, true);
        crate::held::hold_secret(id, "sk-abcdefghijklmnopqrstuv");

        delete_session(id).unwrap();
        assert!(!sidecar.exists());
        assert!(!crate::lead::lead_on(id));
        assert_eq!(crate::held::held_secrets(id), Vec::<String>::new());
        let _ = fs::remove_dir_all(&cfg);
    }

    fn say_hi(id: &str) {
        record_turn(
            id,
            "",
            "grok-4",
            &[InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hi".into())],
            }],
            &Usage::default(),
            "included",
            "hi",
        )
        .unwrap();
    }

    #[test]
    fn dot_ids_are_refused_and_delete_keeps_sibling_sessions() {
        let (cfg, _guard) = isolated("dot-ids");
        for bad in [".", " . ", "...", ".hidden", "trailing.", "a/b", "..", ""] {
            assert_eq!(safe_id(bad), Err("bad session id".to_string()), "{bad:?}");
        }
        assert_eq!(safe_id("shell-ok.1"), Ok("shell-ok.1"));
        say_hi("shell-sibling");
        let sibling_media = sessions_dir().join("shell-sibling");
        fs::create_dir_all(&sibling_media).unwrap();

        assert_eq!(delete_session("."), Err("bad session id".to_string()));
        assert_eq!(delete_session(" . "), Err("bad session id".to_string()));

        assert!(session_file("shell-sibling").unwrap().is_file());
        assert!(sibling_media.is_dir());
        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(unix)]
    #[test]
    fn delete_session_does_not_follow_a_media_symlink() {
        let (cfg, _guard) = isolated("media-link");
        let outside = cfg.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        say_hi("shell-linked");
        std::os::unix::fs::symlink(&outside, sessions_dir().join("shell-linked")).unwrap();

        assert_eq!(delete_session("shell-linked"), Ok(()));

        assert!(!session_file("shell-linked").unwrap().exists());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn delete_session_takes_its_span_file_and_leaves_safety_records() {
        use crate::harness::{append_span, span_path, AccessMode, Span};
        let cfg = crate::harness::test_dir("del-spans");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let id = "shell-del-spans";
        say_hi(id);
        for chat in [id, "shell-keep-spans"] {
            let span = Span::soft_allow(
                chat,
                "click",
                "{}",
                "ok",
                "",
                AccessMode::Supervised,
                "grok_build",
            );
            append_span(&cfg, &span).unwrap();
        }
        let events = cfg.join(crate::harness::safety_events::EVENTS_FILE);
        fs::write(&events, "e\n").unwrap();

        delete_session(id).unwrap();

        assert!(!session_file(id).unwrap().exists());
        assert!(!span_path(&cfg, id).exists());
        assert!(span_path(&cfg, "shell-keep-spans").exists());
        assert_eq!(fs::read_to_string(&events).unwrap(), "e\n");

        say_hi("shell-no-spans");
        assert_eq!(delete_session("shell-no-spans"), Ok(()));
        assert!(!session_file("shell-no-spans").unwrap().exists());
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_write_to_a_deleted_chat_removes_its_span_file() {
        use crate::harness::{append_span, span_path, AccessMode, Span};
        let cfg = crate::harness::test_dir("tomb-spans");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let id = "shell-tomb-spans";
        let late_span = || {
            let span = Span::soft_allow(id, "click", "{}", "ok", "", AccessMode::Supervised, "x");
            append_span(&cfg, &span).unwrap();
            assert!(span_path(&cfg, id).exists());
        };
        say_hi(id);
        tombstone(id);

        late_span();
        record_usage(id, "", "grok-4", &Usage::default(), "included").unwrap();
        assert!(!span_path(&cfg, id).exists());
        assert!(!session_file(id).unwrap().exists());

        late_span();
        say_hi(id);
        assert!(!span_path(&cfg, id).exists());
        assert!(!session_file(id).unwrap().exists());

        assert_eq!(remove_chat_files(id), Ok(()));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn live_session_ids_lists_a_running_session_until_it_ends() {
        let id = "shell-live-ids";
        assert!(!live_session_ids().contains(id));
        let run = attach_run(id, CancelToken::new());
        assert!(live_session_ids().contains(id));
        drop(run);
        assert!(!live_session_ids().contains(id));
        let reply = mark_replying(id);
        assert!(live_session_ids().contains(id));
        drop(reply);
        assert!(!live_session_ids().contains(id));
    }

    /// AC-1: kill after the second tool batch → reopen shows ask + both
    /// batches + Interrupted here.
    #[test]
    fn mid_turn_kill_after_two_batches_shows_interrupted_with_tools() {
        let (_dir, _guard) = isolated("mid-turn-kill");
        let id = "native-mid-turn-kill";
        let [c1, o1] = read_call("b1");
        let [c2, o2] = read_call("b2");
        append_turn_progress(id, "/work", "grok-4.7", &[user("fix both")], &[], true).unwrap();
        append_turn_progress(id, "/work", "grok-4.7", &[c1, o1], &[], false).unwrap();
        append_turn_progress(id, "/work", "grok-4.7", &[c2, o2], &[], false).unwrap();
        let info = load_session(id).unwrap();
        assert!(turn_is_open(&info), "no usage yet");
        assert!(turn_was_interrupted(&info));
        let rows = shown(id);
        assert_eq!(rows[0], ("user".into(), "fix both".into()));
        assert_eq!(
            rows.iter()
                .filter(|(r, t)| r == "assistant" && t.starts_with("Tool read_file"))
                .count(),
            2,
            "{rows:?}"
        );
        assert_eq!(
            rows.last().map(|(r, t)| (r.as_str(), t.as_str())),
            Some(("assistant", INTERRUPTED_HERE))
        );
        let calls = info
            .input()
            .into_iter()
            .filter(|i| matches!(i, InputItem::FunctionCall { .. }))
            .count();
        assert_eq!(calls, 2);
    }

    /// AC-2: a finished turn leaves one record per item (no mid-turn dupes).
    #[test]
    fn finished_turn_after_mid_saves_has_one_of_each_item() {
        let (_dir, _guard) = isolated("mid-turn-finish");
        let id = "native-mid-turn-finish";
        let [c1, o1] = read_call("f1");
        let ask = user("one batch then done");
        append_turn_progress(
            id,
            "/work",
            "grok-4.7",
            std::slice::from_ref(&ask),
            &[],
            true,
        )
        .unwrap();
        append_turn_progress(
            id,
            "/work",
            "grok-4.7",
            &[c1.clone(), o1.clone()],
            &[],
            false,
        )
        .unwrap();
        let reply = assistant("Done.");
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            std::slice::from_ref(&reply),
            &[thought(1, 0, "ok")],
            &Usage::default(),
            "",
            "one batch then done",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        assert!(!turn_is_open(&info));
        assert!(!turn_was_interrupted(&info));
        let items = info.input();
        assert_eq!(items, vec![ask, c1, o1, reply], "exactly one of each item");
        let shown = shown_pairs(&info);
        assert!(
            !shown.iter().any(|(_, t)| t == INTERRUPTED_HERE),
            "{shown:?}"
        );
        let file = fs::read_to_string(session_file(id).unwrap()).unwrap();
        let calls = file.matches("\"type\":\"function_call\"").count();
        assert_eq!(calls, 1, "{file}");
        let opens = file.matches("\"type\":\"turn_open\"").count();
        assert_eq!(opens, 1, "{file}");
        let usages = file.matches("\"type\":\"usage\"").count();
        assert_eq!(usages, 1, "{file}");
    }

    /// AC-3: mid-turn progress then a compacted final save still agree.
    #[test]
    fn compacted_final_save_after_mid_turn_agrees() {
        let (_dir, _guard) = isolated("mid-turn-compact");
        let id = "native-mid-turn-compact";
        let [c1, o1] = read_call("k1");
        append_turn_progress(
            id,
            "/work",
            "grok-4.7",
            &[user("long turn"), c1, o1],
            &[],
            true,
        )
        .unwrap();
        let kept = [
            summary_of("Prior work."),
            user("long turn"),
            assistant("Wrapped up."),
        ];
        record_compacted_turn(
            id,
            "/work",
            "grok-4.7",
            &kept,
            (2, 0),
            &[thought(0, 0, "folding")],
            &Usage::default(),
            "",
        )
        .unwrap();
        let info = load_session(id).unwrap();
        assert!(!turn_is_open(&info));
        assert_eq!(info.input(), kept.to_vec());
        let shown = shown(id);
        assert!(
            !shown.iter().any(|(_, t)| t == INTERRUPTED_HERE),
            "{shown:?}"
        );
        assert!(
            shown.iter().any(|(r, t)| r == "user" && t == "long turn"),
            "{shown:?}"
        );
    }

    /// AC-4: an open marker with a live reply is not shown as interrupted.
    #[test]
    fn open_turn_with_live_reply_is_not_interrupted() {
        let (_dir, _guard) = isolated("mid-turn-live");
        let id = "native-mid-turn-live";
        append_turn_progress(id, "/work", "grok-4.7", &[user("still going")], &[], true).unwrap();
        let _reply = mark_replying(id);
        let info = load_session(id).unwrap();
        assert!(turn_is_open(&info));
        assert!(!turn_was_interrupted(&info));
        let shown = shown_pairs(&info);
        assert!(
            !shown.iter().any(|(_, t)| t == INTERRUPTED_HERE),
            "{shown:?}"
        );
        drop(_reply);
        let info = load_session(id).unwrap();
        assert!(turn_was_interrupted(&info));
        assert_eq!(
            shown_pairs(&info).last().map(|(_, t)| t.as_str()),
            Some(INTERRUPTED_HERE)
        );
    }


    #[test]
    fn rename_with_leading_empty_line_preserves_history() {
        let (_dir, _guard) = isolated("rename-leading-empty");
        let id = "shell-rename-empty";
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("keep me"), assistant("ok")],
            &Usage::default(),
            "",
            "keep me",
        )
        .unwrap();
        let path = session_file(id).expect("path");
        let body = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\n{body}")).unwrap();
        rename_session(id, "Renamed Title").unwrap();
        let info = load_session(id).unwrap();
        assert_eq!(info.title, "Renamed Title");
        assert!(
            shown_pairs(&info)
                .iter()
                .any(|(r, t)| r == "user" && t.starts_with("keep me")),
            "history must survive header update: {:?}",
            shown_pairs(&info)
        );
    }

    #[test]
    fn sync_midturn_export_never_duplicates_messages() {
        let (_dir, _guard) = isolated("midturn-export");
        let cfg = crate::perm::config_dir();

        // Case 1: Normal turn progress -> final record_turn.
        let id_ok = "shell-midturn-ok";
        append_turn_progress(id_ok, "/work", "grok-4.7", &[user("hello ok")], &[], true).unwrap();
        let path_ok = nyx_core::mesh_chat::session_path(&cfg, id_ok);
        let open_parsed = nyx_core::mesh_chat::parse_local_session(&path_ok, id_ok, &cfg).unwrap();
        assert!(open_parsed.has_open_turn);
        let orig_user_id = open_parsed
            .messages
            .iter()
            .find(|m| m.payload.get("role").and_then(|v| v.as_str()) == Some("user"))
            .map(|m| m.id.clone())
            .expect("open turn has stamped user message");
        let (wire_open, deferred) =
            nyx_core::mesh_chat::exportable_wire_messages(&open_parsed, &path_ok, &cfg);
        assert!(
            deferred,
            "trailing open turn must be gated from wire export"
        );
        assert!(wire_open.is_empty());

        record_turn(
            id_ok,
            "/work",
            "grok-4.7",
            &[assistant("reply ok")],
            &Usage::default(),
            "",
            "hello ok",
        )
        .unwrap();
        let closed_parsed =
            nyx_core::mesh_chat::parse_local_session(&path_ok, id_ok, &cfg).unwrap();
        assert!(!closed_parsed.has_open_turn);
        let (wire_closed, deferred2) =
            nyx_core::mesh_chat::exportable_wire_messages(&closed_parsed, &path_ok, &cfg);
        assert!(!deferred2);
        let user_ids: Vec<&str> = wire_closed
            .iter()
            .filter(|m| m.payload.get("role").and_then(|v| v.as_str()) == Some("user"))
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            user_ids,
            vec![orig_user_id.as_str()],
            "user message must keep its write-time syncId without duplication"
        );

        // Case 2: Cancelled/interrupted turn finalized explicitly via finalize_interrupted_turn.
        let id_cancel = "shell-midturn-cancel";
        append_turn_progress(
            id_cancel,
            "/work",
            "grok-4.7",
            &[user("hello cancel")],
            &[],
            true,
        )
        .unwrap();
        assert!(finalize_interrupted_turn(id_cancel).unwrap());
        let path_cancel = nyx_core::mesh_chat::session_path(&cfg, id_cancel);
        let cancel_parsed =
            nyx_core::mesh_chat::parse_local_session(&path_cancel, id_cancel, &cfg).unwrap();
        assert!(!cancel_parsed.has_open_turn);
        assert!(!finalize_interrupted_turn(id_cancel).unwrap());
        let (wire_cancel, deferred_cancel) =
            nyx_core::mesh_chat::exportable_wire_messages(&cancel_parsed, &path_cancel, &cfg);
        assert!(!deferred_cancel);
        assert_eq!(
            wire_cancel
                .iter()
                .filter(|m| m.payload.get("role").and_then(|v| v.as_str()) == Some("user"))
                .count(),
            1
        );

        // Case 3: Crash recovery — re-opening and finalizing again stays idempotent.
        let rec = nyx_core::hub_sync::ChatSyncRecord {
            id: id_cancel.into(),
            header: Some(nyx_core::mesh_chat::export_wire_header(
                &cancel_parsed,
                &cfg,
            )),
            messages: wire_cancel,
            updated_ms: nyx_core::now_ms(),
            deleted: false,
            deleted_at_ms: 0,
        };
        let peer_dir = cfg.join("peer-recv");
        std::fs::create_dir_all(peer_dir.join("sessions")).unwrap();
        nyx_core::mesh_chat::apply_remote_chat_locked(&peer_dir, &rec, false).unwrap();
        nyx_core::mesh_chat::apply_remote_chat_locked(&peer_dir, &rec, false).unwrap();
        let recv_parsed = nyx_core::mesh_chat::parse_local_session(
            &nyx_core::mesh_chat::session_path(&peer_dir, id_cancel),
            id_cancel,
            &peer_dir,
        )
        .unwrap();
        assert_eq!(
            recv_parsed
                .messages
                .iter()
                .filter(|m| m.payload.get("role").and_then(|v| v.as_str()) == Some("user"))
                .count(),
            1
        );
    }

    const LEAK_FIXTURE: &str =
        include_str!("../../nyx-core/testdata/visible_reply/reported_tuneup_monologue.txt");

    #[test]
    fn legacy_leaked_session_reads_as_thought_without_rewriting() {
        let (_dir, _guard) = isolated("legacy-leak-read");
        let id = "legacy-leak-read";
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[user("Check this PC and suggest a tune-up."), assistant(LEAK_FIXTURE)],
            &Usage::default(),
            "",
            "Check this PC and suggest a tune-up.",
        )
        .unwrap();
        let path = session_file(id).expect("session path");
        let before = std::fs::read_to_string(&path).expect("session file");
        assert!(
            before.contains("This turn's required elements"),
            "fixture must stay on disk: {before}"
        );
        let rows = shown_rows(&load_session(id).unwrap());
        let assistants: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                ShownRow::Message {
                    role: "assistant",
                    text,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        for phrase in [
            "This turn's required elements",
            "Let me call report_findings",
            "Sentence 1:",
        ] {
            assert!(
                assistants.iter().all(|t| !t.contains(phrase)),
                "leaked phrase still visible: {phrase} in {assistants:?}"
            );
        }
        assert!(
            rows.iter().any(|row| matches!(
                row,
                ShownRow::Thought(Thought { text, .. })
                    if text.contains("This turn's required elements")
                        || text.contains("Draft:")
            )),
            "leak should remapped to thought: {rows:?}"
        );
        let after = std::fs::read_to_string(&path).expect("session file after read");
        assert_eq!(before, after, "read-time filter must not rewrite the file");
    }

    #[test]
    fn new_filtered_turn_reloads_clean_and_preserves_message_ids() {
        let (_dir, _guard) = isolated("filtered-reload");
        let id = "filtered-reload";
        let clean = "I checked disk and memory; numbers were unavailable.";
        record_turn_with(
            id,
            "/work",
            "grok-4.7",
            &[
                user("Check this PC and suggest a tune-up."),
                assistant(clean),
            ],
            &[thought(0, 0, "Draft: Count: ~60 words. Let me call report_findings.")],
            &Usage::default(),
            "",
            "Check this PC and suggest a tune-up.",
        )
        .unwrap();
        // m-0 = user, m-1 = assistant — same index scheme the UI uses.
        append_reaction(id, &react("👍", 1_700_000_000_001, Some(1)), false).unwrap();
        let info = load_session(id).unwrap();
        let shown = shown_rows(&info);
        let assistants: Vec<_> = shown
            .iter()
            .filter_map(|row| match row {
                ShownRow::Message {
                    role: "assistant",
                    text,
                } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(assistants, vec![clean.to_string()]);
        assert!(
            shown.iter().any(|row| matches!(
                row,
                ShownRow::Thought(Thought { text, .. }) if text.contains("Draft:")
            )),
            "{shown:?}"
        );
        assert!(
            active_reactions(&info).contains_key("m-1"),
            "reaction must stay keyed to assistant message id: {:?}",
            active_reactions(&info)
        );
        let info2 = load_session(id).unwrap();
        assert!(
            active_reactions(&info2).contains_key("m-1"),
            "reload must preserve message ids for reactions"
        );
        assert_eq!(
            shown_rows(&info2)
                .iter()
                .filter_map(|row| match row {
                    ShownRow::Message {
                        role: "assistant",
                        text,
                    } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![clean]
        );
    }

    struct MockTitleRuntime {
        warm: bool,
        reply: Result<String, String>,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        entered: Option<std::sync::mpsc::Sender<()>>,
        release: Option<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
    }

    impl crate::route::local::LocalRuntime for MockTitleRuntime {
        fn classify(&self, _: &str, _: &[&str]) -> Result<Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
            Err("unused".into())
        }
        fn difficulty(&self, _: &str) -> Result<Value, String> {
            Err("unused".into())
        }
        fn warmed(&self) -> bool {
            self.warm
        }
        fn structured_json(
            &self,
            _: &str,
            _: &str,
            _: &Value,
            _: u32,
            _: f32,
            _: &CancelToken,
        ) -> Result<String, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(tx) = &self.entered {
                let _ = tx.send(());
            }
            if let Some(rx_mu) = &self.release {
                let _ = rx_mu.lock().unwrap().recv();
            }
            self.reply.clone()
        }
    }

    #[test]
    fn turn_one_deterministic_then_idle_local_upgrade_runs_once_and_ignores_turn_two() {
        let (_dir, _guard) = isolated("title-upgrade-once");
        let id = "shell-title-1";
        crate::session_title::clear_attempted_for_test(id);
        let opener = "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?";
        record_turn(
            id,
            "/work",
            "local:qwen",
            &[user(opener), assistant("Check bed leveling.")],
            &Usage::default(),
            "",
            opener,
        )
        .unwrap();

        let immediate = load_session(id).unwrap();
        assert_eq!(immediate.title, "Why my K2 Plus first layer fused");
        assert_eq!(immediate.title_provenance, TitleProvenance::Derived);

        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rt: std::sync::Arc<dyn crate::route::local::LocalRuntime> =
            std::sync::Arc::new(MockTitleRuntime {
                warm: true,
                reply: Ok(r#"{"title":"K2 Plus first layer fused"}"#.into()),
                calls: calls.clone(),
                entered: None,
                release: None,
            });
        let upgraded =
            crate::session_title::upgrade_title_with_runtime(id, opener, rt.clone(), CancelToken::new())
                .unwrap();
        assert!(upgraded);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let after = load_session(id).unwrap();
        assert_eq!(after.title, "K2 Plus first layer fused");
        assert_eq!(after.title_provenance, TitleProvenance::LocalModel);

        // Turn 2 must NOT trigger another upgrade pass.
        record_turn(
            id,
            "/work",
            "local:qwen",
            &[user("Try lower bed temp"), assistant("Sounds good.")],
            &Usage::default(),
            "",
            "Try lower bed temp",
        )
        .unwrap();
        let second = crate::session_title::upgrade_title_with_runtime(
            id,
            opener,
            rt,
            CancelToken::new(),
        )
        .unwrap();
        assert!(!second);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(load_session(id).unwrap().title, "K2 Plus first layer fused");
    }

    #[test]
    fn bad_model_outputs_and_reasoning_never_replace_deterministic_title() {
        let (_dir, _guard) = isolated("title-bad-model");
        let opener = "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?";
        for (i, reply) in [
            Err("timeout".to_string()),
            Ok("not json at all".to_string()),
            Ok(r#"Sure! {"title":"K2 Plus first layer fused"}"#.to_string()),
            Ok(r#"{"title":"Sure, here is the answer"}"#.to_string()),
            Ok(r#"<think>thinking forever {"title":"Bad leak"}"#.to_string()),
            Ok(r#"{"choices":[{"message":{"content":"","reasoning_content":"{\"title\":\"Leak\"}"}}]}"#.to_string()),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("shell-bad-title-{i}");
            record_turn(
                &id,
                "/work",
                "local:qwen",
                &[user(opener), assistant("Answer.")],
                &Usage::default(),
                "",
                opener,
            )
            .unwrap();
            let rt: std::sync::Arc<dyn crate::route::local::LocalRuntime> =
                std::sync::Arc::new(MockTitleRuntime {
                    warm: true,
                    reply,
                    calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    entered: None,
                    release: None,
                });
            let upgraded =
                crate::session_title::upgrade_title_with_runtime(&id, opener, rt, CancelToken::new())
                    .unwrap();
            assert!(!upgraded, "case {i} must not upgrade");
            let loaded = load_session(&id).unwrap();
            assert_eq!(loaded.title, "Why my K2 Plus first layer fused");
            assert_eq!(loaded.title_provenance, TitleProvenance::Derived);
        }
    }

    #[test]
    fn user_rename_survives_inflight_local_pass_and_legacy_renamed_migrates() {
        let (dir, _guard) = isolated("title-rename-race");
        let id = "shell-rename-race";
        let opener = "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?";
        record_turn(
            id,
            "/work",
            "local:qwen",
            &[user(opener), assistant("Check z-offset.")],
            &Usage::default(),
            "",
            opener,
        )
        .unwrap();

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rt: std::sync::Arc<dyn crate::route::local::LocalRuntime> =
            std::sync::Arc::new(MockTitleRuntime {
                warm: true,
                reply: Ok(r#"{"title":"K2 Plus first layer fused"}"#.into()),
                calls: calls.clone(),
                entered: Some(entered_tx),
                release: Some(std::sync::Mutex::new(release_rx)),
            });
        let cancel = CancelToken::new();
        let handle = std::thread::spawn({
            let id = id.to_string();
            let cancel = cancel.clone();
            let dir = dir.clone();
            move || {
                let _cfg = crate::perm::ConfigGuard::set(&dir);
                crate::session_title::upgrade_title_with_runtime(&id, opener, rt, cancel).unwrap()
            }
        });
        entered_rx.recv().unwrap();
        // User renames while local pass is in flight (including a conversational phrase).
        rename_session(id, "Hey Nyx, keep my exact title").unwrap();
        release_tx.send(()).unwrap();
        let upgraded = handle.join().unwrap();
        assert!(!upgraded);
        let loaded = load_session(id).unwrap();
        assert_eq!(loaded.title, "Hey Nyx, keep my exact title");
        assert_eq!(loaded.title_provenance, TitleProvenance::User);
        assert!(loaded.renamed);

        // Legacy session header with `renamed: true` and NO `titleProvenance` migrates to User.
        let legacy_id = "native-legacy-renamed";
        let legacy_path = session_file(legacy_id).unwrap();
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        let legacy_header = json!({
            "id": legacy_id,
            "title": "Hey Nyx, my custom legacy title",
            "created": 1000,
            "cwd": "/work",
            "model": "grok-4",
            "engine": "native",
            "renamed": true
        });
        fs::write(&legacy_path, format!("{legacy_header}\n")).unwrap();
        let migrated = load_session(legacy_id).unwrap();
        assert_eq!(migrated.title, "Hey Nyx, my custom legacy title");
        assert_eq!(migrated.title_provenance, TitleProvenance::User);
        assert!(migrated.renamed);
        assert!(!can_upgrade_title_after_turn_one(legacy_id));
    }

    #[test]
    fn tier_a_and_tier_b_chats_get_neutral_generated_title_while_user_rename_stays() {
        let (_dir, _guard) = isolated("title-privacy");
        for (id, ask) in [
            ("shell-tier-a", "Rotate my key sk-abcdefghijklmnopqrstuv please"),
            ("shell-tier-b", "Can you help me prep for my therapy appointment tomorrow?"),
        ] {
            record_turn(
                id,
                "/work",
                "local:qwen",
                &[user(ask), assistant("Okay.")],
                &Usage::default(),
                "",
                ask,
            )
            .unwrap();
            let loaded = load_session(id).unwrap();
            assert_eq!(loaded.title, "Chat", "{id}");
            assert_eq!(loaded.title_provenance, TitleProvenance::Derived);

            let rt: std::sync::Arc<dyn crate::route::local::LocalRuntime> =
                std::sync::Arc::new(MockTitleRuntime {
                    warm: true,
                    reply: Ok(r#"{"title":"Therapy appointment prep"}"#.into()),
                    calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    entered: None,
                    release: None,
                });
            let upgraded =
                crate::session_title::upgrade_title_with_runtime(id, ask, rt, CancelToken::new())
                    .unwrap();
            assert!(!upgraded);
            assert_eq!(load_session(id).unwrap().title, "Chat");
        }

        // User rename of a Tier B chat is left verbatim.
        rename_session("shell-tier-b", "Tuesday therapy notes").unwrap();
        let renamed = load_session("shell-tier-b").unwrap();
        assert_eq!(renamed.title, "Tuesday therapy notes");
        assert_eq!(renamed.title_provenance, TitleProvenance::User);
    }
}
