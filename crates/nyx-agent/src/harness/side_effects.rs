//! Exactly-once sends. A send is keyed by what it does, not by the model's
//! call id: the chat's scope, the tool and its arguments with keys sorted.
//! A replay (a turn re-run after a crash, a resumed card, a re-run routine
//! step) asks the same key and gets the earlier outcome instead of a second
//! message.
//!
//! The record on disk moves `Intended` → `Dispatched` → `Confirmed`, or ends
//! `Unknown` (the answer was lost) or `Cancelled` (Undo or Stop during the
//! hold). A record left at `Dispatched` after a crash reads as unknown: it is
//! never sent again on its own. Records hold the tool name, the stage and a
//! time, never the message. They go after [`KEEP`].

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const LEDGER_DIR: &str = "side-effects";
/// How long a send's record answers replays.
pub const KEEP: Duration = Duration::from_secs(24 * 3600);
/// Links followed from a resumed session back to the first one.
const MAX_LINKS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Intended,
    Dispatched,
    Confirmed,
    Unknown,
    Cancelled,
    /// A desktop or browser action whose uncertain outcome was shown on
    /// resume. Send records never use this stage.
    Reconciled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub tool: String,
    pub stage: Stage,
    pub at_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Link {
    to: String,
}

/// How a dispatched send ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Sent,
    /// The tool answered with a failure: nothing went out.
    NotSent,
    /// The answer was lost: it may have gone.
    Maybe,
}

/// What [`start`] found for a key.
#[derive(Debug)]
pub enum Start {
    /// No earlier send, or one that never left: go ahead.
    Go(Claim),
    /// It already went: the text says when. Not an error.
    Done(String),
    /// It may have gone, was undone, or is going now: do not send.
    Blocked(String),
}

/// The right to send one key, held while the send runs.
#[derive(Debug)]
pub struct Claim {
    dir: PathBuf,
    key: String,
    tool: String,
}

fn live() -> &'static Mutex<HashSet<String>> {
    static LIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LIVE.get_or_init(Mutex::default)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    hex(&h.finalize())
}

/// One send's identity. Argument key order and spacing do not change it.
pub fn action_key(scope: &str, tool: &str, arguments: &str) -> String {
    let args = serde_json::from_str::<Value>(arguments)
        .unwrap_or_else(|_| Value::String(arguments.to_string()));
    crate::mcp::idem::fingerprint(scope, tool, &args)
}

/// The idempotency key a keyed MCP send carries: the same on every retry.
pub fn wire_key(action_key: &str) -> String {
    action_key.chars().take(32).collect()
}

fn ledger(config_dir: &Path) -> PathBuf {
    config_dir.join(LEDGER_DIR)
}

fn link_path(config_dir: &Path, scope: &str) -> PathBuf {
    ledger(config_dir).join(format!("link-{}.json", sha(&[scope])))
}

/// Says that session `fresh` carries on `earlier`'s work, so a send done in
/// `earlier` answers a replay in `fresh`.
pub fn link(config_dir: &Path, fresh: &str, earlier: &str) -> Result<(), String> {
    if fresh == earlier || earlier.trim().is_empty() {
        return Ok(());
    }
    let body = serde_json::to_vec(&Link {
        to: earlier.to_string(),
    })
    .map_err(|e| e.to_string())?;
    super::private_write(&link_path(config_dir, fresh), &body)
}

/// The scope sends are keyed under: the first session of a resumed chain.
pub fn scope_of(config_dir: &Path, session: &str) -> String {
    let mut scope = session.to_string();
    for _ in 0..MAX_LINKS {
        let Ok(raw) = fs::read(link_path(config_dir, &scope)) else {
            break;
        };
        match serde_json::from_slice::<Link>(&raw) {
            Ok(l) if l.to != scope => scope = l.to,
            _ => break,
        }
    }
    scope
}

fn record_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.json"))
}

fn read(dir: &Path, key: &str) -> Option<Record> {
    serde_json::from_slice(&fs::read(record_path(dir, key)).ok()?).ok()
}

fn write(dir: &Path, key: &str, tool: &str, stage: Stage) {
    let rec = Record {
        tool: tool.to_string(),
        stage,
        at_ms: nyx_core::now_ms(),
    };
    if let Ok(body) = serde_json::to_vec(&rec) {
        if let Err(e) = super::private_write(&record_path(dir, key), &body) {
            eprintln!("grokhub side-effect ledger write failed: {e}");
        }
    }
}

/// Removes records and links older than [`KEEP`].
pub fn prune(config_dir: &Path) {
    let Ok(entries) = fs::read_dir(ledger(config_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= KEEP);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn ago(at_ms: u64) -> String {
    let mins = nyx_core::now_ms().saturating_sub(at_ms) / 60_000;
    match mins {
        0 => "less than a minute ago".to_string(),
        1 => "1 minute ago".to_string(),
        n if n < 120 => format!("{n} minutes ago"),
        n => format!("{} hours ago", n / 60),
    }
}

/// Looks the send up before it goes. Records older than [`KEEP`] are gone
/// first, so they never answer. An undone send goes again only with the
/// person watching (`attended`), who gets a fresh Undo; a replay with no one
/// there never sends it.
pub fn start(config_dir: &Path, key: &str, tool: &str, attended: bool) -> Start {
    prune(config_dir);
    let dir = ledger(config_dir);
    let mut going = live().lock().unwrap_or_else(|e| e.into_inner());
    if going.contains(key) {
        return Start::Blocked(
            "This exact send is already going out from another call. Not sent twice.".to_string(),
        );
    }
    match read(&dir, key) {
        Some(r) if r.stage == Stage::Confirmed => {
            return Start::Done(format!(
                "Already sent {} ({}). This exact send went out earlier in this chat, so it was not sent again.",
                ago(r.at_ms),
                r.tool
            ));
        }
        Some(r) if matches!(r.stage, Stage::Dispatched | Stage::Unknown) => {
            return Start::Blocked(format!(
                "This exact send started {} and its answer never came back, so it may already have gone. Not sent again: check where it was going, or ask the person, before sending it.",
                ago(r.at_ms)
            ));
        }
        Some(r) if r.stage == Stage::Cancelled && !attended => {
            return Start::Blocked(format!(
                "This exact send was undone or stopped {}. Not sent again: ask the person before sending it.",
                ago(r.at_ms)
            ));
        }
        _ => {}
    }
    going.insert(key.to_string());
    drop(going);
    write(&dir, key, tool, Stage::Intended);
    Start::Go(Claim {
        dir,
        key: key.to_string(),
        tool: tool.to_string(),
    })
}

impl Claim {
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Right before the send leaves.
    pub fn dispatched(&self) {
        write(&self.dir, &self.key, &self.tool, Stage::Dispatched);
    }

    /// The send's outcome. A plain failure frees the key for a later try.
    pub fn ended(self, how: Ended) {
        match how {
            Ended::Sent => write(&self.dir, &self.key, &self.tool, Stage::Confirmed),
            Ended::Maybe => write(&self.dir, &self.key, &self.tool, Stage::Unknown),
            Ended::NotSent => {
                let _ = fs::remove_file(record_path(&self.dir, &self.key));
            }
        }
    }

    /// Undo or Stop during the hold.
    pub fn cancelled(self) {
        write(&self.dir, &self.key, &self.tool, Stage::Cancelled);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        live()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// How a send's tool output ended: a lost answer may have gone.
pub fn ended_from(failed: bool, timed_out: bool, text: &str) -> Ended {
    if !failed {
        Ended::Sent
    } else if timed_out || crate::mcp::idem::maybe_ran(text) {
        Ended::Maybe
    } else {
        Ended::NotSent
    }
}

#[cfg(test)]
#[path = "side_effects_tests.rs"]
mod tests;
