//! Settings → AI models → Continue with ChatGPT. Browser PKCE on 127.0.0.1,
//! tokens and the issued client id go to the OS keyring. One sign-in at a time.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nyx_agent::chatgpt_plan::{self, PlanStatus};
use nyx_core::chatgpt_siwc::AUTHORIZE_URL;
use serde::Serialize;

pub const SIGN_IN_WAIT: Duration = Duration::from_secs(300);
pub const NO_SIGN_IN: &str = "Start signing in first.";
pub const WAITED_ELSEWHERE: &str = "This sign-in moved to a newer page.";
pub const STOPPED: &str = "ChatGPT sign-in stopped";
const STILL_STOPPING: &str = "The last sign-in is still stopping. Try again in a moment.";
const NOT_THE_PAGE: &str = "That page isn't the ChatGPT sign-in page, so it wasn't opened.";
const START_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStarted {
    pub url: String,
    pub opened: bool,
    pub why: String,
}

struct Running {
    started: SignInStarted,
    stop: Arc<AtomicBool>,
    flow: JoinHandle<Result<PlanStatus, String>>,
}

static SIGN_IN: Mutex<Option<Running>> = Mutex::new(None);
static NEWEST_WAIT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub waiting: Option<SignInStarted>,
}

pub fn sign_in_page_ok(url: &str) -> bool {
    crate::opener::url_ok(url) && url.starts_with(AUTHORIZE_URL) && url.contains('?')
}

pub fn start(
    config_dir: &Path,
    open: impl Fn(&str) -> Result<(), String> + Send + 'static,
) -> Result<SignInStarted, String> {
    nyx_core::offline::check_url(AUTHORIZE_URL).map_err(String::from)?;
    let mut slot = SIGN_IN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(running) = slot.as_ref() {
        if !running.flow.is_finished() {
            return if running.stop.load(Ordering::SeqCst) {
                Err(STILL_STOPPING.into())
            } else {
                Ok(running.started.clone())
            };
        }
    }
    if let Some(ended) = slot.take() {
        let _ = ended.flow.join();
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
                Ok(())
            };
            let stopped = || stop.load(Ordering::SeqCst);
            chatgpt_plan::sign_in(&config, &launch, SIGN_IN_WAIT, &stopped)?;
            if stopped() {
                return Err(STOPPED.into());
            }
            Ok(chatgpt_plan::status(&config))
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
        Err(mpsc::RecvTimeoutError::Disconnected) => match flow.join() {
            Ok(Err(why)) => Err(why),
            _ => Err("The sign-in couldn't start.".into()),
        },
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

pub fn wait() -> Result<PlanStatus, String> {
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

pub fn status() -> SignInStatus {
    let waiting = SIGN_IN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|running| !running.stop.load(Ordering::SeqCst))
        .map(|running| running.started.clone());
    SignInStatus { waiting }
}

pub fn stop() {
    if let Some(running) = SIGN_IN.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        running.stop.store(true, Ordering::SeqCst);
    }
}
