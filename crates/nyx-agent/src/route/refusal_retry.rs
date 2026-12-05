//! When an online model refuses a task, the turn re-runs on the best local
//! model instead of showing the refusal. This module holds the user's
//! Settings switch ("Retry refused tasks on my local model", on by default),
//! which the shell syncs at start and on every change. The app's own
//! approval and hard-limit rules are untouched: they gate tools for every
//! model alike.

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Sync the Settings switch into the agent.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

/// Whether a refused online task retries on the local model.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}
