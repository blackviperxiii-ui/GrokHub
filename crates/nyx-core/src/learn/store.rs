//! The engine's files, under `{config}/learn`:
//!
//! - `signals.jsonl`: the stream, one short line per signal. At
//!   [`SIGNAL_BYTES`] it becomes `signals.jsonl.1` (replacing the older one)
//!   and a new file starts.
//! - `beliefs.json`: every belief, replaced whole through a rename.
//! - `decisions.json`: the decision engine's dials, rule counts and log.
//! - `restore.json`: what was held before the last backup import
//!   ([`super::backup`]), until it is put back or everything is forgotten.
//! - `paused`: an empty file that is there while the user has learning
//!   paused, so both apps on the folder stop together.
//! - `forgotten`: when the user last forgot everything, in Unix
//!   milliseconds, so a signal from before then never brings a line back.
//! - `learn.lock`: held while the beliefs are read, changed and written, so
//!   two apps on one folder never write over each other.
//!
//! Portable beliefs may sync across paired computers when the
//! Adaptive Learning category is opted in (Devices → What syncs). Raw
//! `signals.jsonl`, `decisions.json`, GPU calibration, health/location
//! beliefs, and live situational context stay on this computer.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::belief::{Belief, Beliefs, Shape, Standing};
use super::signal::{Signal, Subject};
use crate::mesh_collections::LearningBeliefPayload;

pub const DIR: &str = "learn";
pub const SIGNALS: &str = "signals.jsonl";
pub const SIGNALS_OLD: &str = "signals.jsonl.1";
pub const BELIEFS: &str = "beliefs.json";
pub const LOCK: &str = "learn.lock";
/// Present while the user has learning paused. Empty.
pub const PAUSED: &str = "paused";
/// When the user last forgot everything, in Unix milliseconds.
pub const FORGOTTEN: &str = "forgotten";
/// Beliefs received from paired computers, by subject.
pub(crate) const SYNCED_BELIEFS: &str = "mesh-beliefs.json";
/// Habits older builds received from paired computers.
pub(crate) const SYNCED_HABITS: &str = "mesh-habits.json";
/// Size of the active signal file at which it rotates, in bytes.
pub const SIGNAL_BYTES: u64 = 384 * 1024;
/// The most the engine's files may take together, in bytes.
pub const DISK_BUDGET: u64 = 2 * 1024 * 1024;

pub fn dir(config_dir: &Path) -> PathBuf {
    config_dir.join(DIR)
}

/// Appends the batch with one write, rotating first when the file has
/// reached [`SIGNAL_BYTES`]. The size is read from the file each time, so two
/// apps appending to one folder rotate at the same point.
pub fn append_signals(config_dir: &Path, batch: &[Signal]) -> std::io::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let dir = dir(config_dir);
    fs::create_dir_all(&dir)?;
    let path = dir.join(SIGNALS);
    if fs::metadata(&path).is_ok_and(|m| m.len() >= SIGNAL_BYTES) {
        let old = dir.join(SIGNALS_OLD);
        let _ = fs::remove_file(&old);
        fs::rename(&path, &old)?;
    }
    let mut text = String::with_capacity(batch.len() * 64);
    for s in batch {
        let line =
            serde_json::to_string(s).map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))?;
        text.push_str(&line);
        text.push('\n');
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(text.as_bytes())
}

/// Removes every file the engine keeps, and notes that `now_ms` is when.
pub fn forget_all(config_dir: &Path, now_ms: u64) -> Result<(), String> {
    let _lock = hold_lock(config_dir);
    let dir = dir(config_dir);
    let at = now_ms.max(forgotten_at(config_dir));
    crate::pulse_writer::write_atomic(&dir.join(FORGOTTEN), &at.to_string())?;
    for name in [
        SIGNALS,
        SIGNALS_OLD,
        BELIEFS,
        super::backup::RESTORE,
        SYNCED_BELIEFS,
        SYNCED_HABITS,
    ] {
        match fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// Holds the engine's lock file until the returned file is dropped. A folder
/// or filesystem without locks still works, just unserialised.
pub fn hold_lock(config_dir: &Path) -> Option<fs::File> {
    let dir = dir(config_dir);
    fs::create_dir_all(&dir).ok()?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK))
        .ok()?;
    f.lock().ok().map(|()| f)
}

/// Every signal on disk, oldest first. Unreadable lines are skipped.
pub fn read_signals(config_dir: &Path) -> Vec<Signal> {
    let dir = dir(config_dir);
    [SIGNALS_OLD, SIGNALS]
        .iter()
        .filter_map(|name| fs::read_to_string(dir.join(name)).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|l| serde_json::from_str::<Signal>(l).ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// When the user last forgot everything, 0 for never.
pub fn forgotten_at(config_dir: &Path) -> u64 {
    fs::read_to_string(dir(config_dir).join(FORGOTTEN))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// The saved beliefs with those synced from paired computers. A missing or
/// unreadable file reads as none.
pub fn load_beliefs(config_dir: &Path) -> Beliefs {
    let mut beliefs: Beliefs = fs::read_to_string(dir(config_dir).join(BELIEFS))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    beliefs.forget_before(forgotten_at(config_dir));
    for (subject, payload) in synced_beliefs(config_dir) {
        if let (Some(key), Some(belief)) = (Subject::parse(&subject), from_synced(&payload)) {
            beliefs.adopt(key, belief);
        }
    }
    beliefs
}

pub(crate) fn synced_beliefs(config_dir: &Path) -> BTreeMap<String, LearningBeliefPayload> {
    fs::read_to_string(dir(config_dir).join(SYNCED_BELIEFS))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// A synced belief as this engine holds it; `None` when it can't be read.
pub(crate) fn from_synced(p: &LearningBeliefPayload) -> Option<Belief> {
    let shape: Shape = serde_json::from_value(p.shape.clone()?).ok()?;
    let standing = match p.standing.as_str() {
        "live" => Standing::Live,
        "wrong" => Standing::Wrong,
        "pinned" => Standing::Pinned,
        "forgotten" => Standing::Forgotten { at_ms: p.last_ms },
        _ => return None,
    };
    Some(Belief {
        shape,
        first_ms: p.first_ms,
        last_ms: p.last_ms,
        source: p.source.clone(),
        standing,
        against: 0,
        forgotten_ms: match standing {
            Standing::Forgotten { at_ms } => at_ms,
            _ => 0,
        },
        seen: Vec::new(),
    })
}

pub fn save_beliefs(config_dir: &Path, beliefs: &Beliefs) -> Result<(), String> {
    let text = serde_json::to_string(beliefs).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&dir(config_dir).join(BELIEFS), &text)
}

/// Bytes the engine's files take now.
pub fn disk_used(config_dir: &Path) -> u64 {
    let dir = dir(config_dir);
    [SIGNALS, SIGNALS_OLD, BELIEFS, super::decide::FILE]
        .iter()
        .filter_map(|name| fs::metadata(dir.join(name)).ok())
        .map(|m| m.len())
        .sum()
}

/// Whether the user has learning paused.
pub fn paused(config_dir: &Path) -> bool {
    dir(config_dir).join(PAUSED).exists()
}

/// Pauses or resumes learning for every app on the folder.
pub fn set_paused(config_dir: &Path, on: bool) -> Result<(), String> {
    let dir = dir(config_dir);
    let path = dir.join(PAUSED);
    if on {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        return fs::write(&path, b"").map_err(|e| e.to_string());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
