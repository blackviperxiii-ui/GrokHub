//! Undo-send hold. After the Send card is approved, a send Nyx Agent puts on
//! the wire itself waits [`WINDOW`] before it leaves, with one Undo on the
//! chat's bar. Only the person's click can undo it ([`UndoAsk`]); no model
//! tool, review pass or automation can cancel or release a hold. A record on
//! disk covers the wait, so a hold the app never finished (closed, crashed,
//! slept through) shows as not sent instead of vanishing.
//!
//! Every hold counts toward the send rail's rate limit ([`rate_check`]):
//! [`PER_MINUTE`] and [`PER_HOUR`] sends across the app.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::UndoAsk;

/// How long a send waits for Undo. Superhuman's window; Gmail's default is
/// shorter and goes up to 30 s.
pub const WINDOW: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);
pub const HOLDS_DIR: &str = "send-holds";
/// Sends a minute and an hour the send rail lets through.
pub const PER_MINUTE: usize = 5;
pub const PER_HOUR: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// Where a hold stands, as the chat's bar shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldState {
    Holding,
    Sent,
    Undone,
    Stopped,
}

impl HoldState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Holding => "holding",
            Self::Sent => "sent",
            Self::Undone => "undone",
            Self::Stopped => "stopped",
        }
    }
}

/// One held send, as its pending record keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldSend {
    pub id: String,
    pub chat: String,
    pub label: String,
    pub held_ms: u64,
}

/// Holds waiting now: call id → Undo asked.
fn live() -> &'static Mutex<HashMap<String, bool>> {
    static LIVE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    LIVE.get_or_init(Mutex::default)
}

/// When each hold in the last hour started.
fn sent_log() -> &'static Mutex<VecDeque<Instant>> {
    static SENT: OnceLock<Mutex<VecDeque<Instant>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// The send rail's rate limit: `Err` once [`PER_MINUTE`] holds started in the
/// last minute or [`PER_HOUR`] in the last hour.
pub fn rate_check(now: Instant) -> Result<(), String> {
    let mut log = sent_log().lock().unwrap_or_else(|e| e.into_inner());
    rate_within(&mut log, now)
}

fn rate_within(log: &mut VecDeque<Instant>, now: Instant) -> Result<(), String> {
    while log
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= HOUR)
    {
        log.pop_front();
    }
    let last_minute = log
        .iter()
        .filter(|t| now.saturating_duration_since(**t) < MINUTE)
        .count();
    if last_minute >= PER_MINUTE {
        return Err(format!(
            "{last_minute} sends in the last minute, the limit is {PER_MINUTE}; send the rest later"
        ));
    }
    if log.len() >= PER_HOUR {
        return Err(format!(
            "{} sends in the last hour, the limit is {PER_HOUR}; send the rest later",
            log.len()
        ));
    }
    Ok(())
}

fn record_path(config_dir: &Path, id: &str) -> PathBuf {
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    config_dir.join(HOLDS_DIR).join(format!("{name}.json"))
}

/// Waits up to `window` for Undo, `stop` (Stop or halt), or the end of the
/// window, whichever comes first. Only [`HoldState::Sent`] lets the send go.
/// The pending record lives exactly as long as the wait.
pub fn hold(
    config_dir: &Path,
    held: &HeldSend,
    window: Duration,
    stop: &dyn Fn() -> bool,
) -> HoldState {
    let stamp = Instant::now();
    {
        let mut log = sent_log().lock().unwrap_or_else(|e| e.into_inner());
        while log
            .front()
            .is_some_and(|t| stamp.saturating_duration_since(*t) >= HOUR)
        {
            log.pop_front();
        }
        log.push_back(stamp);
    }
    let path = record_path(config_dir, &held.id);
    if let Ok(bytes) = serde_json::to_vec(held) {
        let _ = super::private_write(&path, &bytes);
    }
    live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(held.id.clone(), false);
    let start = Instant::now();
    let end = loop {
        {
            let mut map = live().lock().unwrap_or_else(|e| e.into_inner());
            let undone = map.get(&held.id).copied().unwrap_or(false);
            let end = if undone {
                Some(HoldState::Undone)
            } else if stop() {
                Some(HoldState::Stopped)
            } else if start.elapsed() >= window {
                Some(HoldState::Sent)
            } else {
                None
            };
            if let Some(end) = end {
                map.remove(&held.id);
                break end;
            }
        }
        std::thread::sleep(POLL);
    };
    if end != HoldState::Sent {
        let mut log = sent_log().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = log.iter().rposition(|t| *t == stamp) {
            log.remove(pos);
        }
    }
    let _ = fs::remove_file(&path);
    end
}

/// Holds, then runs `send` only when the hold ends [`HoldState::Sent`].
pub fn hold_then<T>(
    config_dir: &Path,
    held: &HeldSend,
    window: Duration,
    stop: &dyn Fn() -> bool,
    send: impl FnOnce() -> T,
) -> (HoldState, Option<T>) {
    let end = hold(config_dir, held, window, stop);
    (end, (end == HoldState::Sent).then(send))
}

/// The tool result when a hold ended without sending. The call's arguments
/// come back whole (clipped) so the draft is kept.
pub fn not_sent_text(end: HoldState, arguments: &str) -> String {
    let draft: String = arguments.chars().take(4000).collect();
    let why = match end {
        HoldState::Undone => "Cancelled: the person pressed Undo",
        _ => "Cancelled: the run stopped",
    };
    format!(
        "{why}, so nothing was sent. Do not send it again unless they ask. The draft is kept: {draft}"
    )
}

/// The person's Undo on a held send. Errs once the send has left or stopped.
pub fn undo(id: &str, _ask: UndoAsk) -> Result<(), String> {
    let mut map = live().lock().unwrap_or_else(|e| e.into_inner());
    match map.get_mut(id) {
        Some(asked) => {
            *asked = true;
            Ok(())
        }
        None => Err("Too late to undo: that send already left or was stopped.".into()),
    }
}

/// Holds a past run left behind: they never left. A hold waiting now in this
/// process is not one of them.
pub fn unsent(config_dir: &Path) -> Vec<HeldSend> {
    let Ok(dir) = fs::read_dir(config_dir.join(HOLDS_DIR)) else {
        return Vec::new();
    };
    let map = live().lock().unwrap_or_else(|e| e.into_inner());
    let mut rows: Vec<HeldSend> = dir
        .flatten()
        .filter_map(|entry| fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<HeldSend>(&bytes).ok())
        .filter(|held| !map.contains_key(&held.id))
        .collect();
    rows.sort_by_key(|held| held.held_ms);
    rows
}

/// The person read the "not sent" row: drop its record.
pub fn dismiss_unsent(config_dir: &Path, id: &str) -> Result<(), String> {
    if live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(id)
    {
        return Err("That send is still waiting.".into());
    }
    match fs::remove_file(record_path(config_dir, id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
#[path = "send_hold_tests.rs"]
mod tests;
