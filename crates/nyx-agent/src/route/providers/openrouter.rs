//! Connecting an OpenRouter account: the browser sign-in (OAuth PKCE), its
//! code fallback for a browser that can't come back, and a pasted key. All
//! three end in [`connect`]: the new key is checked with OpenRouter, saved to
//! the keyring, and its destination allowed. [`disconnect`] undoes it.
//!
//! A saved key is replaced only once a new one is checked, so a sign-in that
//! fails, is refused or is cancelled leaves it working. Keys, codes and
//! verifiers go to openrouter.ai and the keyring and nowhere else.

use std::cell::Cell;

use nyx_core::model_registry::free_budget;
use nyx_core::model_registry::free_roster::is_free_wire;
use nyx_core::model_registry::quota::{parse_openrouter_key, OpenRouterQuota};

use super::*;
use crate::harness::{grant_destination, guard_quiet, revoke_grant, UserClick};
use crate::loopback_local::{LocalCallback, NoCode};

/// How long the browser has to come back. OpenRouter's code lasts as long.
pub const SIGN_IN_WAIT: Duration = Duration::from_secs(600);
/// The id [`parse_base_url`] gives [`OPENROUTER_BASE`].
pub const ID: &str = "openrouter";
/// OpenRouter's page of keys, to delete one there too.
pub const KEYS_PAGE: &str = "https://openrouter.ai/settings/keys";

pub const CANCELLED: &str = "Connection cancelled";
pub const STOPPED: &str = "OpenRouter sign-in stopped";
pub const TIMED_OUT: &str = "OpenRouter sign-in timed out";
pub const KEY_REFUSED: &str = "OpenRouter refused that key. Check it and try again.";
const NOT_CHECKED: &str = "The key wasn't saved, because OpenRouter couldn't check it. Try again.";
const BAD_CODE: &str = "Paste the whole code from OpenRouter's page.";

const AUTH: &str = "https://openrouter.ai/auth";
const EXCHANGE: &str = "https://openrouter.ai/api/v1/auth/keys";
/// The name the new key gets on OpenRouter's keys page.
const KEY_LABEL: &str = "Nyx Agent";
/// How long the exchange and an account read may take. Both are small, and
/// somebody is looking at "Waiting".
const ANSWER_WAIT: Duration = Duration::from_secs(25);
/// A 429 that doesn't say how long, and the longest pause taken at its word.
const PAUSE_MS: u64 = 60_000;
const LONGEST_PAUSE_MS: u64 = DAY_MS;

/// One connect or disconnect at a time: each changes the key, the list and
/// the grant together. Never held over a request.
static CHANGING: Mutex<()> = Mutex::new(());

#[cfg(target_os = "windows")]
pub const KEYCHAIN_OFF: &str = "Nyx Agent can't reach Windows Credential Manager, where it keeps keys, so nothing was saved. Check that the Credential Manager service is running, then try again.";
#[cfg(target_os = "macos")]
pub const KEYCHAIN_OFF: &str = "Nyx Agent can't reach your Mac's keychain, where it keeps keys, so nothing was saved. Unlock the login keychain in Keychain Access, then try again.";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const KEYCHAIN_OFF: &str = "Nyx Agent can't reach this computer's keychain, where it keeps keys, so nothing was saved. Start or unlock your keyring (GNOME Keyring or KWallet), then try again.";

// ---- Getting a key ------------------------------------------------------------

/// OpenRouter's sign-in page. With a callback it sends the browser back to us
/// and returns `state` unchanged; without one it shows a code to paste. No
/// limit, expiry or workspace is asked for: those stay the person's own to
/// set on OpenRouter.
fn auth_url(callback: Option<(&str, &str)>, challenge: &str) -> String {
    let mut fields = Vec::new();
    if let Some((redirect, _)) = callback {
        fields.push(("callback_url", redirect));
    }
    fields.push(("code_challenge", challenge));
    fields.push(("code_challenge_method", "S256"));
    if let Some((_, state)) = callback {
        fields.push(("state", state));
    }
    fields.push(("key_label", KEY_LABEL));
    format!("{AUTH}?{}", nyx_core::pkce::form(&fields))
}

/// Whether a sign-in may start: online, a keyring to save into and a consent
/// ledger that can take the grant. Asked before any page opens, so nobody
/// signs in for a key that can't be kept.
pub fn ready_to_connect(config_dir: &Path) -> Result<(), String> {
    nyx_core::offline::check_url(EXCHANGE).map_err(String::from)?;
    if let Some(why) = ConsentLedger::load(config_dir).locked() {
        return Err(why.message());
    }
    read_key(config_dir, ID)
        .map(|_| ())
        .map_err(|()| KEYCHAIN_OFF.to_string())
}

/// Sign in on the page `open` shows and come back with a new key. Nothing is
/// saved here. The callback must carry this sign-in's `state`, and the code
/// only buys a key together with this verifier (PKCE). Ends early, with
/// nothing bought, once `stop` says so.
pub fn browser_key(
    config_dir: &Path,
    open: &dyn Fn(&str) -> Result<(), String>,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<Zeroizing<String>, String> {
    // Offline only: no browser page and no port, not a refusal after signing in.
    nyx_core::offline::check_url(EXCHANGE).map_err(String::from)?;
    let callback = LocalCallback::bind()?;
    let verifier = Zeroizing::new(nyx_core::pkce::pkce_verifier());
    let state = nyx_core::pkce::oauth_nonce();
    open(&auth_url(
        Some((&callback.redirect(), &state)),
        &nyx_core::pkce::pkce_challenge(&verifier),
    ))?;
    let started = Instant::now();
    let code = callback
        .wait(&state, wait, &|| started.elapsed(), stop)
        .map_err(|why| match why {
            NoCode::Denied => CANCELLED.to_string(),
            NoCode::Stopped => STOPPED.to_string(),
            NoCode::TimedOut => TIMED_OUT.to_string(),
            NoCode::Failed(e) => e,
        })?;
    // The port closes here, so a page that loads again finds nobody to sell
    // the same code to.
    drop(callback);
    exchange(config_dir, &code, &verifier)
}

/// A sign-in that ends in a code the person pastes, for a browser that can't
/// reach this computer.
pub struct CodeSignIn {
    pub url: String,
    verifier: Zeroizing<String>,
    started: Instant,
}

impl CodeSignIn {
    pub fn start() -> Self {
        let verifier = Zeroizing::new(nyx_core::pkce::pkce_verifier());
        Self {
            url: auth_url(None, &nyx_core::pkce::pkce_challenge(&verifier)),
            verifier,
            started: Instant::now(),
        }
    }

    pub fn expired(&self) -> bool {
        self.started.elapsed() >= SIGN_IN_WAIT
    }

    /// Buy the key with the pasted `code`.
    pub fn key(&self, config_dir: &Path, code: &str) -> Result<Zeroizing<String>, String> {
        let code = code.trim();
        if code.is_empty() || code.len() > 2048 || code.contains(char::is_whitespace) {
            return Err(BAD_CODE.into());
        }
        exchange(config_dir, code, &self.verifier)
    }
}

/// Trade a code for a key, once. The request carries no user data.
fn exchange(config_dir: &Path, code: &str, verifier: &str) -> Result<Zeroizing<String>, String> {
    guard_quiet(config_dir, &EgressReq::new(EXCHANGE, &[]))?;
    let body = Zeroizing::new(
        json!({"code": code, "code_verifier": verifier, "code_challenge_method": "S256"})
            .to_string(),
    );
    let headers = [
        ("User-Agent".to_string(), USER_AGENT.to_string()),
        ("Content-Type".into(), "application/json".into()),
    ];
    let r = transport_for(config_dir).post_within(EXCHANGE, &headers, &body, Some(ANSWER_WAIT))?;
    if !(200..300).contains(&r.status) {
        return Err(format!(
            "OpenRouter didn't hand over a key (HTTP {})",
            r.status
        ));
    }
    #[derive(Deserialize)]
    struct Bought {
        key: String,
    }
    let answer = Zeroizing::new(r.body);
    serde_json::from_str::<Bought>(&answer)
        .ok()
        .map(|b| Zeroizing::new(b.key))
        .map(|k| Zeroizing::new(k.trim().to_string()))
        .filter(|k| !k.is_empty())
        .ok_or_else(|| "OpenRouter's answer had no key".to_string())
}

// ---- The account --------------------------------------------------------------

/// Why OpenRouter's account (`GET /api/v1/key`) couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// 401: the key doesn't work.
    Refused,
    /// 429: the key may be fine, ask again after this long.
    RateLimited { wait_ms: u64 },
    /// No answer, or none that makes sense. Says nothing about the key.
    Failed(String),
}

/// How long a 429 asks to wait: `Retry-After` in seconds, else OpenRouter's
/// `X-RateLimit-Reset` (Unix ms), else a minute.
pub(in crate::route) fn pause_ms(headers: &[(String, String)], now_ms: u64) -> u64 {
    let number = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.trim().parse::<u64>().ok())
    };
    number("retry-after")
        .map(|s| s.saturating_mul(1000))
        .or_else(|| number("x-ratelimit-reset").map(|at| at.saturating_sub(now_ms)))
        .filter(|ms| *ms > 0)
        .unwrap_or(PAUSE_MS)
        .min(LONGEST_PAUSE_MS)
}

/// Whether a 429 is the account's own limit. A model's provider running out
/// of room is news about that model alone, and its answer names the provider.
pub(in crate::route) fn account_limited(body: &str) -> bool {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let error = &v["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let upstream = ["provider_name", "provider_code", "raw"]
        .iter()
        .any(|k| !error["metadata"][*k].is_null())
        || message.contains("upstream");
    message.contains("free-models-per") || !upstream
}

/// The account behind `key`. Asks nothing of a model and carries no user data.
fn read_account(
    config_dir: &Path,
    p: &Provider,
    key: &str,
    now_ms: u64,
) -> Result<OpenRouterQuota, AccountError> {
    let r = transport_for(config_dir)
        .get_within(
            &format!("{}/key", p.api_root()),
            &p.headers(key),
            ANSWER_WAIT,
        )
        .map_err(AccountError::Failed)?;
    match r.status {
        200..=299 => serde_json::from_str::<Value>(&r.body)
            .ok()
            .filter(|v| v["data"].is_object())
            .map(|v| parse_openrouter_key(&v, now_ms))
            .ok_or_else(|| AccountError::Failed("OpenRouter's answer made no sense".into())),
        401 => Err(AccountError::Refused),
        429 => Err(AccountError::RateLimited {
            wait_ms: pause_ms(&r.headers, now_ms),
        }),
        other => Err(AccountError::Failed(format!(
            "OpenRouter answered HTTP {other}"
        ))),
    }
}

/// The account behind the saved key, read only under your grant for its host.
pub(in crate::route) fn saved_account(
    config_dir: &Path,
    p: &Provider,
    now_ms: u64,
) -> Result<OpenRouterQuota, AccountError> {
    let sent = key(config_dir, &p.id)
        .ok_or_else(|| AccountError::Failed("no key in the keyring".into()))?;
    let url = format!("{}/key", p.api_root());
    if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
        guard_provider(config_dir, &EgressReq::new(&url, &[]))
    {
        return Err(AccountError::Failed(reason));
    }
    let read = read_account(config_dir, p, &sent, now_ms);
    // The key was replaced meanwhile: this answer is about the old one.
    if read_key(config_dir, &p.id).is_ok_and(|now| now.as_deref() != Some(&*sent)) {
        return Err(AccountError::Failed("the key changed".into()));
    }
    read
}

/// A call came back 401. Only news while `sent` is still the saved key: a
/// call that left before a reconnect says nothing about the new one.
pub(super) fn note_refused_key(config_dir: &Path, p: &Provider, sent: &str) {
    if key(config_dir, &p.id).is_some_and(|saved| *saved == sent) {
        crate::route::quota::update(config_dir, |ledger| {
            ledger.note_openrouter_refused();
            true
        });
    }
}

// ---- Connect and disconnect ---------------------------------------------------

/// Where a key to connect came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFrom {
    /// OpenRouter just made it, so it is kept even when the check after gets
    /// no answer.
    SignIn,
    /// Typed or pasted: saved only once OpenRouter knows it.
    Pasted,
}

/// Check `key`, save it in place of any older one and allow openrouter.ai:
/// the person's Connect click, under the line that says what is sent, is the
/// consent. A first connection picks "Free — automatic" unless another cloud
/// AI (`other_ai`) already answers. `stop` is asked last before saving.
pub fn connect(
    config_dir: &Path,
    new_key: &str,
    from: KeyFrom,
    other_ai: bool,
    stop: &dyn Fn() -> bool,
    now_ms: u64,
) -> Result<(), String> {
    ready_to_connect(config_dir)?;
    let new_key = check_key(new_key)?;
    let (base_url, kind, id) = parse_base_url(OPENROUTER_BASE)?;
    let candidate = Provider {
        id,
        kind,
        base_url,
        added_at: now_ms,
        free_only: false,
        pick: None,
    };
    let url = format!("{}/key", candidate.api_root());
    guard_quiet(config_dir, &EgressReq::new(&url, &[]))?;
    let account = match read_account(config_dir, &candidate, new_key, now_ms) {
        Ok(read) => read,
        Err(AccountError::Refused) => return Err(KEY_REFUSED.into()),
        // A busy OpenRouter is no reason to throw a key away.
        Err(AccountError::RateLimited { wait_ms }) => OpenRouterQuota {
            limited_until_ms: now_ms.saturating_add(wait_ms),
            ..OpenRouterQuota::default()
        },
        Err(AccountError::Failed(_)) if from == KeyFrom::SignIn => OpenRouterQuota::default(),
        Err(AccountError::Failed(_)) => return Err(NOT_CHECKED.into()),
    };
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    if stop() {
        return Err(STOPPED.into());
    }
    let first = provider(config_dir, ID).is_none();
    add_provider(config_dir, OPENROUTER_BASE, new_key, now_ms).map_err(|why| {
        if why == KEYRING_OFF {
            KEYCHAIN_OFF.to_string()
        } else {
            why
        }
    })?;
    free_budget::change(config_dir, |b| {
        b.new_account();
        if let Some(day) = account.free_day()
            && b.begin_sync(true, now_ms)
        {
            b.end_sync(Some(day), now_ms);
        }
    });
    crate::route::quota::update(config_dir, |ledger| {
        ledger.openrouter = account;
        true
    });
    if first && !other_ai {
        select(config_dir, Selection::Free)?;
    }
    let dest = candidate.dest();
    if ConsentLedger::load(config_dir)
        .destination_grant(&dest, CALL_DATA)
        .is_none()
    {
        grant_destination(config_dir, &dest, CALL_DATA, UserClick::from_click())?;
    }
    Ok(())
}

/// Wait out a [`connect`] that is past its last look at `stop`. After this,
/// one that was told to stop has either saved everything or saves nothing.
pub fn settle() {
    drop(CHANGING.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Remove the key from the keyring, take back every grant for openrouter.ai
/// and forget the account and its model list. Doing it again is fine. When one
/// part can't be done the others still are, and the reason comes back.
pub fn disconnect(config_dir: &Path) -> Result<(), String> {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let failed = Cell::new(None);
    let keep = |done: Result<(), String>| {
        if let Err(why) = done {
            failed.set(failed.take().or(Some(why)));
        }
    };
    // The grant first: with it gone nothing more is sent, whatever the
    // keyring does next.
    let ledger = ConsentLedger::load(config_dir);
    match ledger.locked() {
        Some(why) => keep(Err(why.message())),
        None => {
            let dest = egress_dest(OPENROUTER_BASE);
            for grant in ledger.active().filter(|g| g.destination == dest) {
                keep(revoke_grant(config_dir, &grant.id).map(|_| ()));
            }
        }
    }
    match remove_provider(config_dir, ID) {
        Err(why) if why != NOT_ADDED => keep(Err(why)),
        _ => {
            free_budget::change(config_dir, |b| b.new_account());
            crate::route::quota::update(config_dir, |ledger| {
                ledger.openrouter = OpenRouterQuota::default();
                true
            });
        }
    }
    keep(crate::free_response_cache::clear(config_dir));
    failed.take().map_or(Ok(()), Err)
}

/// Whether only free models may answer: "Free — automatic", or one free
/// model you picked.
pub fn free_only(config_dir: &Path) -> bool {
    provider(config_dir, ID).is_some_and(|p| p.free_only)
}

/// The model you picked, by OpenRouter's own id. `None`: automatic.
pub fn pick(config_dir: &Path) -> Option<String> {
    provider(config_dir, ID).and_then(|p| p.pick)
}

/// What the model selector can be set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Auto, over everything connected.
    Auto,
    /// The best free model that is up.
    Free,
    /// One OpenRouter model. A free one keeps the app to free models.
    Model(String),
}

/// Save what the person chose.
pub fn select(config_dir: &Path, to: Selection) -> Result<(), String> {
    let (free_only, pick) = match to {
        Selection::Auto => (false, None),
        Selection::Free => (true, None),
        Selection::Model(id) => (is_free_wire(&id), Some(id)),
    };
    let mut all = saved_rows(config_dir);
    let row = all.iter_mut().find(|p| p.id == ID).ok_or(NOT_ADDED)?;
    row.free_only = free_only;
    row.pick = pick;
    save_providers(config_dir, &all)
}

/// Where the connection stands, before what the account says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Off,
    /// A key is saved, and openrouter.ai isn't allowed.
    NotAllowed,
    On,
    /// Added, but the keyring has no key any more.
    KeyGone,
    /// Added, and the keyring can't be read right now.
    KeychainOff,
}

pub fn link(config_dir: &Path) -> Link {
    let Some(p) = provider(config_dir, ID) else {
        return Link::Off;
    };
    match provider_state(config_dir, &ConsentLedger::load(config_dir), &p) {
        ProviderState::Ready => Link::On,
        ProviderState::NotAllowed => Link::NotAllowed,
        ProviderState::NoKey if read_key(config_dir, ID).is_err() => Link::KeychainOff,
        ProviderState::NoKey => Link::KeyGone,
    }
}

#[cfg(test)]
#[path = "openrouter_tests.rs"]
mod tests;
