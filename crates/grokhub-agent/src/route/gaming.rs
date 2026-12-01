//! Gaming state bridge for router decisions (`auto:gaming_online`,
//! `auto:offline_gaming_hold`, prewarm cancellation). Kept pure and free of
//! `grokhub-desktop` dependencies via a probe hook registered at app startup.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static GAMING: AtomicBool = AtomicBool::new(false);
static PROBE: OnceLock<fn() -> bool> = OnceLock::new();

thread_local! {
    static TEST_GAMING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Update the explicit gaming state (e.g. from sampler ticks or headless callers).
pub fn set_active(on: bool) {
    GAMING.store(on, Ordering::SeqCst);
}

/// Register the host desktop probe (`grokhub_desktop::game_guard::peek().gaming`).
pub fn register_probe(probe: fn() -> bool) {
    let _ = PROBE.set(probe);
}

/// True when a game or protected fullscreen app is active on this machine.
pub fn is_active() -> bool {
    if let Some(forced) = TEST_GAMING.with(std::cell::Cell::get) {
        return forced;
    }
    GAMING.load(Ordering::SeqCst) || PROBE.get().is_some_and(|f| f())
}

/// RAII thread-local override for gaming state in tests.
#[cfg(test)]
pub struct ForceGamingGuard(Option<bool>);

#[cfg(test)]
impl ForceGamingGuard {
    pub fn set(on: Option<bool>) -> Self {
        Self(TEST_GAMING.with(|cell| cell.replace(on)))
    }
}

#[cfg(test)]
impl Drop for ForceGamingGuard {
    fn drop(&mut self) {
        TEST_GAMING.with(|cell| cell.set(self.0));
    }
}
