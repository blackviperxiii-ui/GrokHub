//! The money rail's ledger: what Nyx Agent spent in the world over the last
//! day, in cents. It lives in the config dir, so closing the app does not
//! reset the daily cap. Model usage is never written here.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE: &str = "spend-log.json";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// One writer at a time, so two payments can't both read the old total.
static LOCK: Mutex<()> = Mutex::new(());

/// Spends as `(when_ms, cents)` from the last day. A missing or unreadable
/// file reads as nothing spent.
fn recent(config_dir: &Path, now_ms: u64) -> Vec<(u64, u64)> {
    let spends: Vec<(u64, u64)> = fs::read(path(config_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    spends
        .into_iter()
        .filter(|(at, _)| now_ms.saturating_sub(*at) < DAY_MS)
        .collect()
}

/// Cents spent in the 24 hours before `now_ms`.
pub fn spent_within_day(config_dir: &Path, now_ms: u64) -> u64 {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    recent(config_dir, now_ms).iter().map(|(_, c)| c).sum()
}

/// Adds a spend, dropping entries older than a day.
pub fn record(config_dir: &Path, now_ms: u64, cents: u64) -> Result<(), String> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut spends = recent(config_dir, now_ms);
    spends.push((now_ms, cents));
    let bytes = serde_json::to_vec(&spends).map_err(|e| e.to_string())?;
    super::private_write(&path(config_dir), &bytes)
}
