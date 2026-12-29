//! Connect OpenRouter, in Settings → AI models and first-run setup.
//! OpenRouter's browser PKCE flow (`openrouter::browser_key`, a localhost
//! callback) buys a new key, and `openrouter_account::connect` saves it and
//! turns OpenRouter on. The key goes from the sign-in thread straight to the
//! keyring; it is never returned, shown or logged.
//!
//! A browser that doesn't open still finishes: the page shows the link to
//! open by hand, and the callback completes the sign-in. One sign-in runs at
//! a time and goes on while you use the rest of the app. A page that comes
//! back while it waits picks it up again ([`status`] on load, and [`start`]
//! hands back the same link), and only the newest [`wait`] gets the result. A
//! page reloaded after the key was saved sees it connected. [`stop`] ends it
//! early.
//!
//! A browser that can't come back to this computer shows a code instead
//! ([`start_code`]), and [`finish_code`] trades it in. The verifier that goes
//! with it stays here.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nyx_agent::route::providers::openrouter::{self, CodeSignIn, KeyFrom};
use serde::Serialize;

use crate::ai_models::AiModelsView;
use crate::openrouter_account;

/// Wait asked for with no sign-in started.
pub const NO_SIGN_IN: &str = "Start signing in first.";
/// A newer page is waiting for this sign-in, so this wait ends quietly.
pub const WAITED_ELSEWHERE: &str = "This sign-in moved to a newer page.";
/// What the sign-in ends with after [`stop`].
pub const STOPPED: &str = openrouter::STOPPED;
/// A code with no sign-in to go with it.
pub const NO_CODE: &str = "That code's sign-in has ended. Start again for a new one.";
/// The flow tried to open a page that isn't OpenRouter's sign-in page.
const NOT_THE_PAGE: &str = "That page isn't OpenRouter's sign-in page, so it wasn't opened.";
/// How long the start waits for the flow to reach the browser.
const START_WAIT: Duration = Duration::from_secs(5);

/// The sign-in has reached the browser. `opened` false: the page shows `url`
/// to open by hand, with `why`. The sign-in keeps waiting either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStarted {
    pub url: String,
    pub opened: bool,
    pub why: String,
}

/// The one sign-in at a time.
struct Running {
    /// What [`start`] first said, for a page that picks the sign-in up again.
    started: SignInStarted,
    stop: Arc<AtomicBool>,
    /// Ends with the page once the key is saved, or why it wasn't.
    flow: JoinHandle<Result<AiModelsView, String>>,
}

static SIGN_IN: Mutex<Option<Running>> = Mutex::new(None);
/// The newest [`wait`]; an older one ends with [`WAITED_ELSEWHERE`].
static NEWEST_WAIT: AtomicU64 = AtomicU64::new(0);
/// The sign-in a pasted code belongs to, until it is used, stopped or expired.
static CODE: Mutex<Option<CodeWait>> = Mutex::new(None);
/// Moves on when a code or a key being pasted should no longer connect.
static PASTE: AtomicU64 = AtomicU64::new(0);

struct CodeWait {
    sign_in: CodeSignIn,
    started: SignInStarted,
    /// [`PASTE`] when it started.
    round: u64,
}

/// What a page that just loaded picks up: a sign-in that waits for the
/// browser, or one that waits for its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub waiting: Option<SignInStarted>,
    pub code: Option<SignInStarted>,
}

/// Only OpenRouter's own sign-in page opens from this flow.
pub fn sign_in_page_ok(url: &str) -> bool {
    crate::opener::url_ok(url)
        && url
            .strip_prefix("https://openrouter.ai/auth?")
            .is_some_and(|query| !query.is_empty())
}

/// Start signing in: OpenRouter's page opens with `open`. While a sign-in
/// waits, a start opens nothing and hands back that sign-in's link. Offline
/// only, or no keychain to save into, opens no page and takes no port.
/// `other_ai`: see `openrouter::connect`.
pub fn start(
    config_dir: &Path,
    open: impl Fn(&str) -> Result<(), String> + Send + 'static,
    other_ai: bool,
) -> Result<SignInStarted, String> {
    start_within(config_dir, open, other_ai, openrouter::SIGN_IN_WAIT)
}

/// [`start`] with the time the browser has to call back.
fn start_within(
    config_dir: &Path,
    open: impl Fn(&str) -> Result<(), String> + Send + 'static,
    other_ai: bool,
    wait: Duration,
) -> Result<SignInStarted, String> {
    openrouter::ready_to_connect(config_dir)?;
    // One way in at a time.
    end_paste();
    let mut slot = SIGN_IN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(running) = slot.as_ref() {
        if !running.flow.is_finished() && !running.stop.load(Ordering::SeqCst) {
            return Ok(running.started.clone());
        }
    }
    // One that ended with nobody waiting has saved its key. One that was
    // stopped may still be in a request, and saves nothing when that ends. A
    // wait for either has nothing to do with the one that starts here.
    if slot.take().is_some() {
        NEWEST_WAIT.fetch_add(1, Ordering::SeqCst);
    }
    let (tell, told) = mpsc::channel::<(String, Result<(), String>)>();
    let stop = Arc::new(AtomicBool::new(false));
    let config = config_dir.to_path_buf();
    let flow = std::thread::spawn({
        let stop = stop.clone();
        move || {
            let _pin = nyx_agent::perm::ConfigGuard::set(config.clone());
            let launch = |url: &str| {
                let opened = if sign_in_page_ok(url) {
                    open(url)
                } else {
                    Err(NOT_THE_PAGE.to_string())
                };
                let _ = tell.send((url.to_string(), opened));
                // A browser that didn't open still gets the link by hand, so
                // the flow keeps waiting for the callback.
                Ok(())
            };
            let stopped = || stop.load(Ordering::SeqCst);
            let key = openrouter::browser_key(&config, &launch, wait, &stopped)?;
            openrouter_account::connect(&config, &key, KeyFrom::SignIn, other_ai, &stopped)
        }
    });
    match told.recv_timeout(START_WAIT) {
        Ok((url, opened)) => {
            let started = SignInStarted {
                url,
                opened: opened.is_ok(),
                why: opened.err().unwrap_or_default(),
            };
            *slot = Some(Running {
                started: started.clone(),
                stop,
                flow,
            });
            Ok(started)
        }
        // The flow ended before any page: no port, or Offline only.
        Err(mpsc::RecvTimeoutError::Disconnected) => match flow.join() {
            Ok(Err(why)) => Err(why),
            _ => Err("The sign-in couldn't start.".into()),
        },
        // Nothing reached the page, so nothing may keep waiting.
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stop.store(true, Ordering::SeqCst);
            *slot = Some(Running {
                started: SignInStarted {
                    url: String::new(),
                    opened: false,
                    why: String::new(),
                },
                stop,
                flow,
            });
            Err("The sign-in couldn't reach the browser. Try again.".into())
        }
    }
}

/// Wait for the sign-in to end: the page with OpenRouter connected, or why it
/// isn't. A newer wait takes over, and this one ends
/// with [`WAITED_ELSEWHERE`].
pub fn wait() -> Result<AiModelsView, String> {
    let me = NEWEST_WAIT.fetch_add(1, Ordering::SeqCst) + 1;
    loop {
        {
            let mut slot = SIGN_IN.lock().unwrap_or_else(|e| e.into_inner());
            if NEWEST_WAIT.load(Ordering::SeqCst) != me {
                return Err(WAITED_ELSEWHERE.into());
            }
            match slot.as_ref() {
                None => return Err(NO_SIGN_IN.into()),
                Some(running) if running.flow.is_finished() => {
                    let ended = slot.take().ok_or(NO_SIGN_IN)?;
                    return ended
                        .flow
                        .join()
                        .unwrap_or_else(|_| Err("The sign-in stopped.".into()));
                }
                Some(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A sign-in to pick up on load: one that waits (or ended with nobody
/// waiting; [`wait`] hands it over).
pub fn status() -> SignInStatus {
    let waiting = SIGN_IN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|running| !running.stop.load(Ordering::SeqCst))
        .map(|running| running.started.clone());
    let code = codes()
        .as_ref()
        .filter(|c| !c.sign_in.expired())
        .map(|c| c.started.clone());
    SignInStatus { waiting, code }
}

fn codes() -> std::sync::MutexGuard<'static, Option<CodeWait>> {
    CODE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Out of its slot, so two pastes at once can't both trade a code in.
fn take_code() -> Option<CodeWait> {
    codes().take()
}

/// Sign in with a code: OpenRouter's page opens with `open` and shows a code
/// to paste into [`finish_code`]. Ends a browser sign-in that waits.
pub fn start_code(
    config_dir: &Path,
    open: impl Fn(&str) -> Result<(), String>,
) -> Result<SignInStarted, String> {
    openrouter::ready_to_connect(config_dir)?;
    stop();
    let round = PASTE.load(Ordering::SeqCst);
    let sign_in = CodeSignIn::start();
    let opened = if sign_in_page_ok(&sign_in.url) {
        open(&sign_in.url)
    } else {
        Err(NOT_THE_PAGE.to_string())
    };
    let started = SignInStarted {
        url: sign_in.url.clone(),
        opened: opened.is_ok(),
        why: opened.err().unwrap_or_default(),
    };
    *codes() = Some(CodeWait {
        sign_in,
        started: started.clone(),
        round,
    });
    Ok(started)
}

/// Trade the pasted `code` for a key and connect. A code OpenRouter won't take
/// leaves the sign-in open for another try.
pub fn finish_code(config_dir: &Path, code: &str, other_ai: bool) -> Result<AiModelsView, String> {
    let waiting = take_code()
        .filter(|c| !c.sign_in.expired())
        .ok_or(NO_CODE)?;
    let round = waiting.round;
    let key = match waiting.sign_in.key(config_dir, code) {
        Ok(key) => key,
        Err(why) => {
            let mut slot = codes();
            if !paste_ended(round) {
                slot.get_or_insert(waiting);
            }
            return Err(why);
        }
    };
    openrouter_account::connect(config_dir, &key, KeyFrom::SignIn, other_ai, &|| {
        paste_ended(round)
    })
}

/// Connect with a key the person has, once OpenRouter knows it.
pub fn paste_key(config_dir: &Path, key: &str, other_ai: bool) -> Result<AiModelsView, String> {
    let round = PASTE.load(Ordering::SeqCst);
    openrouter_account::connect(config_dir, key, KeyFrom::Pasted, other_ai, &|| {
        paste_ended(round)
    })
}

fn paste_ended(round: u64) -> bool {
    PASTE.load(Ordering::SeqCst) != round
}

/// A pasted code or key that is on its way no longer connects, and a code
/// asked for is forgotten.
fn end_paste() {
    PASTE.fetch_add(1, Ordering::SeqCst);
    take_code();
}

/// Stop whichever way in is open: the port closes, and once this returns
/// nothing more is saved. The page's [`wait`] ends with [`STOPPED`]. Nothing
/// to stop is fine.
pub fn stop() {
    end_paste();
    if let Some(running) = SIGN_IN.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        running.stop.store(true, Ordering::SeqCst);
    }
    openrouter::settle();
}

/// The sign-in's flow has ended (tests wait on it instead of sleeping).
#[cfg(test)]
fn flow_ended() -> bool {
    SIGN_IN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|running| running.flow.is_finished())
}

#[cfg(test)]
#[path = "openrouter_sign_in_tests.rs"]
mod tests;
