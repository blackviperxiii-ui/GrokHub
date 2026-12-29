//! Answers of OpenRouter's free models to tasks that always ask the same
//! thing (sorting, tagging, redacting, summing up), so the same input costs
//! one request, not two. Chat, code and anything with tools never come here,
//! which is also why asking for a reply again always gets a new one.
//!
//! - Only a whole answer that a free model gave is kept. An error, a cut-off
//!   or an empty answer never is.
//! - An entry is found by a hash of everything that shapes the answer: the
//!   task, the free models in use, the messages, the answer's form, the
//!   privacy setting and the connection. The key itself is never part of it.
//! - The same task asked twice at the same time is sent once.
//! - Entries live in the app's folder on this computer, sealed with the key
//!   the private memories use. They are open only where there never was a key.
//!   A week, or 100 MB, is the most that stays. A file that can't be read is
//!   dropped.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use nyx_core::model_registry::store::{read_json, write_json};

use crate::client::{CancelToken, ClientError, ResponsesRequest, TurnOutput};
use crate::harness::at_rest::{self, Locked};
use crate::route::providers::{self, openrouter};
use crate::route::{cost_aware, free_roster};

/// The setting. Missing means on.
const KEY: &str = "reuseFreeAnswers";
const FOLDER: &str = "free_answers";
const COUNTS_FILE: &str = "free_answers_saved.json";
/// Goes up when what is sent for a task changes in a way the hash can't see.
const VERSION: u32 = 1;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const KEEP_MS: u64 = 7 * DAY_MS;
const MOST_BYTES: u64 = 100 * 1024 * 1024;

/// Tasks whose answer depends on their input and nothing else.
const REPEATABLE: [&str; 5] = [
    "background:classify",
    "background:triage",
    "background:redact",
    "background:summarize",
    crate::route::CLASS_COMPACT,
];

pub(crate) fn is_repeatable(class: &str) -> bool {
    REPEATABLE.contains(&class.trim())
}

// ---- What Settings shows ----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAnswers {
    /// "Reuse saved answers for repeated tasks".
    pub on: bool,
    /// How many are kept now.
    pub kept: usize,
    /// Free requests they made unnecessary in the last seven days.
    pub saved_this_week: u64,
}

pub fn view(config_dir: &Path) -> SavedAnswers {
    let today = nyx_core::now_ms() / DAY_MS;
    SavedAnswers {
        on: enabled(config_dir),
        kept: files(config_dir).len(),
        saved_this_week: counts(config_dir)
            .range(week_from(today)..)
            .map(|(_, n)| n)
            .sum(),
    }
}

pub fn enabled(config_dir: &Path) -> bool {
    cost_aware::flag(config_dir, KEY).unwrap_or(true)
}

pub fn set_enabled(config_dir: &Path, on: bool) -> Result<(), String> {
    nyx_core::app_json::patch(config_dir, &[(KEY, json!(on))])
}

/// Drop every saved answer.
pub fn clear(config_dir: &Path) -> Result<(), String> {
    let _one = lock();
    DROPS.fetch_add(1, Ordering::SeqCst);
    match std::fs::remove_dir_all(folder(config_dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Drop what was saved for the chat `id`: it was deleted, or part of it was.
pub fn forget_chat(config_dir: &Path, id: &str) {
    let tag = tag(id);
    let _one = lock();
    DROPS.fetch_add(1, Ordering::SeqCst);
    for file in files(config_dir) {
        let keep = read_json::<Entry>(&file.path).is_some_and(|e| !e.chats.contains(&tag));
        if !keep {
            let _ = std::fs::remove_file(&file.path);
        }
    }
}

// ---- On disk ------------------------------------------------------------------

/// Goes up each time saved answers are dropped, so an answer asked for before
/// that isn't saved after it. Changed only under `lock`.
static DROPS: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct Entry {
    saved_ms: u64,
    /// Hashes of the chats it came up in.
    chats: Vec<String>,
    answer: String,
}

struct File {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

/// Writers and the sweep take turns.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn folder(config_dir: &Path) -> PathBuf {
    config_dir.join(FOLDER)
}

fn files(config_dir: &Path) -> Vec<File> {
    let Ok(dir) = std::fs::read_dir(folder(config_dir)) else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| {
            let meta = f.metadata().ok()?;
            Some(File {
                path: f.path(),
                bytes: meta.len(),
                used: meta.modified().unwrap_or(UNIX_EPOCH),
            })
        })
        .collect()
}

fn hash(text: &str) -> String {
    nyx_core::skill::sha256_hex_bytes(text.as_bytes())
}

fn tag(chat: &str) -> String {
    hash(&format!("chat:{chat}"))
}

fn aad(key: &str) -> String {
    format!("free-answer:{key}")
}

fn read(config_dir: &Path, key: &str, chat: &str, now: u64) -> Option<String> {
    let _one = lock();
    let path = folder(config_dir).join(format!("{key}.json"));
    if !path.exists() {
        return None;
    }
    let drop_it = || {
        let _ = std::fs::remove_file(&path);
        None
    };
    let Some(mut entry) = read_json::<Entry>(&path) else {
        return drop_it();
    };
    if now.saturating_sub(entry.saved_ms) > KEEP_MS {
        return drop_it();
    }
    let answer = if at_rest::is_sealed_line(&entry.answer) {
        match at_rest::read_key(config_dir, true) {
            Some(Ok(Some(k))) => match at_rest::open_with(&k, &aad(key), &entry.answer)
                .and_then(|plain| String::from_utf8(plain.to_vec()).ok())
            {
                Some(plain) => plain,
                None => return drop_it(),
            },
            // The keyring is locked for now. The entry is fine.
            _ => return None,
        }
    } else {
        entry.answer.clone()
    };
    let tag = tag(chat);
    if entry.chats.contains(&tag) {
        // The oldest use goes first when room runs out.
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
    } else {
        entry.chats.push(tag);
        let _ = write_json(&path, &entry);
    }
    Some(answer)
}

/// Keep `answer`, unless saved answers were dropped since `drops` was read.
fn save(config_dir: &Path, key: &str, chat: &str, answer: &str, now: u64, drops: u64) {
    let answer = match at_rest::write_key(config_dir) {
        Ok(k) => match at_rest::seal_with(&k, &aad(key), answer.as_bytes()) {
            Ok(sealed) => sealed,
            Err(_) => return,
        },
        // Without a keyring it is kept like the chats themselves are.
        Err(Locked::Unavailable) if !at_rest::had_key(config_dir) => answer.to_string(),
        // There is a key, only not now: rather no saved answer than an open one.
        Err(_) => return,
    };
    let entry = Entry {
        saved_ms: now,
        chats: vec![tag(chat)],
        answer,
    };
    let _one = lock();
    if DROPS.load(Ordering::SeqCst) != drops {
        return;
    }
    let _ = write_json(&folder(config_dir).join(format!("{key}.json")), &entry);
    sweep(config_dir, MOST_BYTES);
}

/// Drop what is too old, then the least recently used down to `most` bytes.
fn sweep(config_dir: &Path, most: u64) {
    let mut kept = files(config_dir);
    kept.sort_by_key(|f| f.used);
    let mut total: u64 = kept.iter().map(|f| f.bytes).sum();
    let oldest = SystemTime::now() - Duration::from_millis(KEEP_MS);
    for file in kept {
        if total <= most && file.used >= oldest {
            break;
        }
        if std::fs::remove_file(&file.path).is_ok() {
            total -= file.bytes;
        }
    }
}

fn week_from(today: u64) -> u64 {
    today.saturating_sub(6)
}

fn counts(config_dir: &Path) -> BTreeMap<u64, u64> {
    read_json(&config_dir.join(COUNTS_FILE)).unwrap_or_default()
}

fn count_one(config_dir: &Path, now: u64) {
    let _one = lock();
    let today = now / DAY_MS;
    let mut days = counts(config_dir).split_off(&week_from(today));
    *days.entry(today).or_default() += 1;
    let _ = write_json(&config_dir.join(COUNTS_FILE), &days);
}

// ---- Asking -------------------------------------------------------------------

thread_local! {
    /// The last whole answer a free model gave on this thread.
    static FREE_ANSWER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// A free model gave the whole answer `turn`.
pub(crate) fn note_free_answer(turn: &TurnOutput) {
    FREE_ANSWER.set(Some(turn.text.clone()));
}

/// One task on its way: the ones that ask the same wait for it here.
#[derive(Default)]
struct Flight {
    /// `Some(None)`: it ended without an answer to share.
    done: Mutex<Option<Option<String>>>,
    landed: Condvar,
}

type Flights = HashMap<(PathBuf, String), Arc<Flight>>;

fn flights() -> std::sync::MutexGuard<'static, Flights> {
    static FLIGHTS: std::sync::LazyLock<Mutex<Flights>> = std::sync::LazyLock::new(Mutex::default);
    FLIGHTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The first of the callers that ask the same. The others go on once it is
/// dropped, however it ended.
struct Leader {
    at: (PathBuf, String),
    flight: Arc<Flight>,
    answer: Option<String>,
}

impl Drop for Leader {
    fn drop(&mut self) {
        flights().remove(&self.at);
        let mut done = self.flight.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = Some(self.answer.take());
        self.flight.landed.notify_all();
    }
}

/// The answer to `req`: the saved one when there is one, else what `ask`
/// brings, which is saved when a free model gave it.
pub(crate) fn reuse(
    config_dir: &Path,
    class: &str,
    req: &ResponsesRequest,
    cancel: &CancelToken,
    ask: impl FnOnce() -> Result<TurnOutput, ClientError>,
) -> Result<TurnOutput, ClientError> {
    let Some(key) = key_of(config_dir, class, req) else {
        return ask();
    };
    let chat = req.conversation_id.as_str();
    let at = (config_dir.to_path_buf(), key.clone());
    let mut leader = loop {
        let flight = {
            let mut all = flights();
            match all.get(&at) {
                Some(flight) => flight.clone(),
                None => {
                    let flight = Arc::new(Flight::default());
                    all.insert(at.clone(), flight.clone());
                    break Leader {
                        at: at.clone(),
                        flight,
                        answer: None,
                    };
                }
            }
        };
        if let Some(answer) = wait_for(&flight, cancel)? {
            count_one(config_dir, nyx_core::now_ms());
            // The chat it now also belongs to.
            let _ = read(config_dir, &key, chat, nyx_core::now_ms());
            return Ok(answered(answer));
        }
    };
    if let Some(answer) = read(config_dir, &key, chat, nyx_core::now_ms()) {
        leader.answer = Some(answer.clone());
        count_one(config_dir, nyx_core::now_ms());
        return Ok(answered(answer));
    }
    FREE_ANSWER.set(None);
    let drops = DROPS.load(Ordering::SeqCst);
    let turn = ask()?;
    let from_free = FREE_ANSWER.take().is_some_and(|text| text == turn.text);
    let whole = !turn.truncated && turn.calls.is_empty() && !turn.text.trim().is_empty();
    // Switched off or disconnected meanwhile: then it isn't kept. `save` looks
    // whether saved answers were dropped.
    if from_free && whole && key_of(config_dir, class, req).as_deref() == Some(key.as_str()) {
        save(
            config_dir,
            &key,
            chat,
            &turn.text,
            nyx_core::now_ms(),
            drops,
        );
        leader.answer = Some(turn.text.clone());
    }
    Ok(turn)
}

fn answered(text: String) -> TurnOutput {
    TurnOutput {
        text,
        ..TurnOutput::default()
    }
}

/// What the task on its way brings; `None` when nothing to share.
fn wait_for(flight: &Flight, cancel: &CancelToken) -> Result<Option<String>, ClientError> {
    const LOOK: Duration = Duration::from_millis(100);
    let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(answer) = done.as_ref() {
            return Ok(answer.clone());
        }
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        done = flight
            .landed
            .wait_timeout(done, LOOK)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// Where the answer to `req` is kept. `None` when it isn't a task to keep, or
/// no free model could have it.
fn key_of(config_dir: &Path, class: &str, req: &ResponsesRequest) -> Option<String> {
    let kept = is_repeatable(class)
        && req.tools.is_empty()
        && !req.hosted_search
        && enabled(config_dir)
        && openrouter::link(config_dir) == openrouter::Link::On
        && (openrouter::free_only(config_dir) || cost_aware::enabled(config_dir));
    if !kept {
        return None;
    }
    let connection = providers::provider(config_dir, openrouter::ID)?;
    let privacy = free_roster::privacy(config_dir);
    let parts: Value = json!([
        VERSION,
        class.trim(),
        free_roster::standing_order(config_dir),
        [
            privacy.retain,
            privacy.train,
            privacy.account_blocks_training
        ],
        [connection.base_url, connection.added_at.to_string()],
        req.effort,
        format!("{:?}", req.text_format),
        format!("{:?}", req.input),
    ]);
    Some(hash(&parts.to_string()))
}

#[cfg(test)]
#[path = "free_response_cache_tests.rs"]
mod tests;
