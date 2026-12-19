//! Retention for the traces in `spans/`. A file untouched for
//! [`SPAN_KEEP_DAYS`] goes, then the oldest files go until the folder fits
//! [`SPAN_CAP_BYTES`]. A chat's file goes when the chat is deleted
//! ([`remove_session_spans`]). A file a live run still writes never goes, and
//! neither do the traces in [`KEPT_TRACES`]: the app reads them back as
//! state (the "Don't do this again" choices, and the model-call records that
//! routing learns sizing, budget and spend from). The other system traces that
//! share the folder (self-review, model registry, heartbeat) are history that
//! nothing reads back, so they age out like a chat's.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::proactive::PROACTIVE_TRACE;
use super::span::span_path;
use crate::route::cabin::MODEL_TRACE;

/// A span file not written for this many days is removed.
pub const SPAN_KEEP_DAYS: u64 = 30;
/// Past this many bytes (1 GiB), the oldest span files go first.
pub const SPAN_CAP_BYTES: u64 = 1_073_741_824;
/// The sweep runs once at app start, then once a day.
pub const SPAN_SWEEP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// Traces the sweep and a chat delete never remove.
pub const KEPT_TRACES: &[&str] = &[PROACTIVE_TRACE, MODEL_TRACE];

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpanSweep {
    pub removed: usize,
    pub freed_bytes: u64,
    /// Bytes left in `spans/` after the sweep, not counting [`KEPT_TRACES`].
    pub left_bytes: u64,
}

fn file_name(config_dir: &Path, session_id: &str) -> Option<std::ffi::OsString> {
    span_path(config_dir, session_id)
        .file_name()
        .map(|n| n.to_os_string())
}

fn kept(config_dir: &Path, path: &Path) -> bool {
    let name = path.file_name();
    KEPT_TRACES
        .iter()
        .any(|t| file_name(config_dir, t).as_deref() == name)
}

/// Remove span files untouched for `keep_days`, then the least recently
/// written ones until `spans/` fits `cap`. Files of the sessions in `live`
/// and the [`KEPT_TRACES`] stay. A live run's bytes count toward `cap`; the
/// kept traces' do not, so a large kept file can never push out a fresh chat.
pub fn sweep_spans(
    config_dir: &Path,
    live: &HashSet<String>,
    keep_days: u64,
    cap: u64,
    now: SystemTime,
) -> SpanSweep {
    let _lap = crate::timing::lap("spans:sweep");
    let keep = Duration::from_secs(keep_days * 24 * 60 * 60);
    let live: HashSet<_> = live
        .iter()
        .filter_map(|id| file_name(config_dir, id))
        .collect();
    let Ok(entries) = fs::read_dir(config_dir.join("spans")) else {
        return SpanSweep::default();
    };
    let mut total: u64 = 0;
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        let path = e.path();
        if !meta.is_file() || kept(config_dir, &path) {
            continue;
        }
        total += meta.len();
        if path.extension().and_then(|x| x.to_str()) != Some("jsonl")
            || live.contains(&e.file_name())
        {
            continue;
        }
        let at = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((at, meta.len(), path));
    }
    files.sort();
    let mut out = SpanSweep::default();
    for (at, len, path) in files {
        let old = now.duration_since(at).is_ok_and(|age| age > keep);
        if !old && total <= cap {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            out.removed += 1;
            out.freed_bytes += len;
        }
    }
    out.left_bytes = total;
    out
}

/// Remove the span file of a deleted chat. A chat with no file is fine.
pub fn remove_session_spans(config_dir: &Path, session_id: &str) -> Result<(), String> {
    let path = span_path(config_dir, session_id);
    if kept(config_dir, &path) {
        return Ok(());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Sweep now, then every [`SPAN_SWEEP_EVERY`], on a thread of its own.
pub fn start(config_dir: PathBuf) {
    let started = std::thread::Builder::new()
        .name("span-retention".into())
        .spawn(move || loop {
            sweep_spans(
                &config_dir,
                &crate::session::live_session_ids(),
                SPAN_KEEP_DAYS,
                SPAN_CAP_BYTES,
                SystemTime::now(),
            );
            std::thread::sleep(SPAN_SWEEP_EVERY);
        });
    if let Err(err) = started {
        eprintln!("span retention: {err}");
    }
}

#[cfg(test)]
#[path = "span_retention_tests.rs"]
mod tests;
