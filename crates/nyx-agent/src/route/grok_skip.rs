//! A Grok sign-in that cannot answer is skipped, quietly.
//!
//! A signed-in account can still be unusable: no subscription that covers app
//! use, no usage left, or a sign-in xAI refuses. The first refused call says
//! so; from then on (and across app restarts) the router treats the Grok
//! account as not there until the skip's window ends or the person signs in
//! again. It then goes to a key, a provider or Local AI without another failed
//! call and without an error in the chat. An API key is a separate bucket and
//! is never skipped here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::model_registry::{Credential, Registry};
use serde::{Deserialize, Serialize};

use crate::client::ClientError;
use crate::plan_room::{self, PlanRoom};

/// The file under the models folder that keeps the skip across restarts.
const FILE: &str = "grok_account_skip.json";

/// No subscription that covers app use: check again after this long.
pub const NO_SUBSCRIPTION_MS: u64 = 6 * 60 * 60 * 1000;
/// Out of usage with no reset time from xAI: check again after this long.
pub const NO_USAGE_MS: u64 = 60 * 60 * 1000;
/// A sign-in xAI refused: it may be a token that a fresh sign-in fixes.
pub const SIGN_IN_REFUSED_MS: u64 = 15 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    NoSubscription,
    NoUsage,
    SignInRefused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skip {
    pub cause: Cause,
    pub until_ms: u64,
}

static CACHE: Mutex<BTreeMap<PathBuf, Option<Skip>>> = Mutex::new(BTreeMap::new());

fn path(config_dir: &Path) -> PathBuf {
    nyx_core::model_registry::store::models_dir(config_dir).join(FILE)
}

fn load(config_dir: &Path) -> Option<Skip> {
    let text = std::fs::read_to_string(path(config_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// What a failed Grok sign-in call says about the account, `None` when the
/// failure says nothing about it (an outage, a limit that clears in seconds).
pub fn cause_of(err: &ClientError, now_ms: u64) -> Option<(Cause, u64)> {
    match err {
        ClientError::KeyOffer { status, message } if plan_room::plan_refusal(*status, message) => {
            let lower = message.to_ascii_lowercase();
            let only_usage = lower.contains("run out of available resources")
                && !lower.contains("active grok subscription")
                && !lower.contains("subscription tier");
            if only_usage {
                Some((Cause::NoUsage, now_ms.saturating_add(NO_USAGE_MS)))
            } else {
                Some((
                    Cause::NoSubscription,
                    now_ms.saturating_add(NO_SUBSCRIPTION_MS),
                ))
            }
        }
        ClientError::KeyOffer { .. } => Some((
            Cause::SignInRefused,
            now_ms.saturating_add(SIGN_IN_REFUSED_MS),
        )),
        ClientError::PaymentRequired { .. } => {
            Some((Cause::NoUsage, now_ms.saturating_add(NO_USAGE_MS)))
        }
        _ => None,
    }
}

/// When xAI's own headers say the pool is empty: no requests or no tokens
/// left. The skip ends when xAI says the window resets, else after
/// [`NO_USAGE_MS`].
pub fn empty_room(room: &PlanRoom, now_ms: u64) -> Option<Skip> {
    if now_ms.saturating_sub(room.seen_ms) > plan_room::FRESH_MS {
        return None;
    }
    if room.requests_left != Some(0) && room.tokens_left != Some(0) {
        return None;
    }
    let wait_ms = room
        .reset_secs
        .map_or(NO_USAGE_MS, |s| s.saturating_mul(1000));
    let until_ms = room.seen_ms.saturating_add(wait_ms);
    (now_ms < until_ms).then_some(Skip {
        cause: Cause::NoUsage,
        until_ms,
    })
}

/// Remember that a Grok sign-in call failed this way. Only a sign-in call
/// counts: a refused API key is a different account.
pub fn note_failure(config_dir: &Path, err: &ClientError, signed_in_call: bool, now_ms: u64) {
    if !signed_in_call {
        return;
    }
    if let Some((cause, until_ms)) = cause_of(err, now_ms) {
        set(config_dir, Some(Skip { cause, until_ms }));
    }
}

fn set(config_dir: &Path, skip: Option<Skip>) {
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(config_dir.to_path_buf(), skip);
    let file = path(config_dir);
    match skip {
        Some(skip) => {
            if let Ok(bytes) = serde_json::to_vec(&skip) {
                let _ = nyx_core::work_file::write_private_atomic(&file, &bytes);
            }
        }
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// Forget the skip: the person signed in or out, or an answer came back.
pub fn clear(config_dir: &Path) {
    set(config_dir, None);
}

/// The skip in force at `now_ms`, if the Grok account is being passed over.
pub fn active(config_dir: &Path, now_ms: u64) -> Option<Skip> {
    let saved = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *cache
            .entry(config_dir.to_path_buf())
            .or_insert_with(|| load(config_dir))
    };
    saved
        .filter(|s| now_ms < s.until_ms)
        .or_else(|| plan_room::latest().and_then(|room| empty_room(&room, now_ms)))
}

/// The registry the router picks from while the Grok sign-in is skipped: the
/// plan reads as no sign-in, so the same path that serves a new user with no
/// account (a key, a provider, then the device) takes the step. Only when
/// another route exists; with nothing else the router still tries Grok so
/// the real reason reaches the person.
pub fn demote(reg: &mut Registry, skipped: bool, other_route: bool) -> bool {
    let demote = skipped && other_route && reg.entitlement.credential == Credential::Plan;
    if demote {
        reg.entitlement.credential = Credential::None;
    }
    demote
}

#[cfg(test)]
pub(crate) fn forget_for_test(config_dir: &Path) {
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(config_dir);
    let _ = std::fs::remove_file(path(config_dir));
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIER: &str = "You have either run out of available resources or do not have an active Grok subscription.";

    fn key_offer(status: u16, message: &str) -> ClientError {
        ClientError::KeyOffer {
            status,
            message: message.into(),
        }
    }

    #[test]
    fn a_plan_refusal_is_no_subscription_for_six_hours() {
        assert_eq!(
            cause_of(&key_offer(403, TIER), 1_000),
            Some((Cause::NoSubscription, 1_000 + NO_SUBSCRIPTION_MS))
        );
    }

    #[test]
    fn a_pool_only_refusal_is_no_usage() {
        let usage = key_offer(
            403,
            "The caller does not have permission. You have run out of available resources.",
        );
        assert_eq!(cause_of(&usage, 0), Some((Cause::NoUsage, NO_USAGE_MS)));
        assert_eq!(
            cause_of(&key_offer(403, "forbidden"), 0),
            Some((Cause::SignInRefused, SIGN_IN_REFUSED_MS)),
            "a 403 without xAI's plan wording is a rejected sign-in"
        );
    }

    #[test]
    fn a_rejected_sign_in_and_zero_credit_each_skip_for_their_window() {
        assert_eq!(
            cause_of(&key_offer(401, "could not be validated"), 5),
            Some((Cause::SignInRefused, 5 + SIGN_IN_REFUSED_MS))
        );
        assert_eq!(
            cause_of(
                &ClientError::PaymentRequired {
                    status: 402,
                    message: "no credit".into()
                },
                5
            ),
            Some((Cause::NoUsage, 5 + NO_USAGE_MS))
        );
    }

    #[test]
    fn an_outage_or_a_short_limit_says_nothing_about_the_account() {
        for err in [
            ClientError::Disconnect,
            ClientError::IdleTimeout,
            ClientError::Server {
                status: 503,
                message: "busy".into(),
                retry_after_secs: None,
            },
            ClientError::RateLimited {
                retry_after_secs: Some(2),
                message: "slow down".into(),
            },
        ] {
            assert_eq!(cause_of(&err, 0), None, "{err}");
        }
    }

    #[test]
    fn an_empty_pool_in_xais_headers_skips_until_the_reset() {
        let room = PlanRoom {
            requests_left: Some(0),
            reset_secs: Some(600),
            seen_ms: 10_000,
            ..PlanRoom::default()
        };
        assert_eq!(
            empty_room(&room, 20_000),
            Some(Skip {
                cause: Cause::NoUsage,
                until_ms: 610_000
            })
        );
        assert_eq!(empty_room(&room, 610_000), None, "the window has reset");
        let has_room = PlanRoom {
            requests_left: Some(3),
            tokens_left: Some(900),
            seen_ms: 10_000,
            ..PlanRoom::default()
        };
        assert_eq!(empty_room(&has_room, 20_000), None);
        let stale = PlanRoom {
            tokens_left: Some(0),
            seen_ms: 0,
            ..PlanRoom::default()
        };
        assert_eq!(empty_room(&stale, plan_room::FRESH_MS + 1), None);
    }

    #[test]
    fn a_skip_survives_a_restart_and_ends_on_clear_or_expiry() {
        let dir = crate::harness::test_dir("grok-skip-persist");
        forget_for_test(&dir);
        assert_eq!(active(&dir, 1), None);
        note_failure(&dir, &key_offer(403, TIER), true, 1_000);
        let want = Skip {
            cause: Cause::NoSubscription,
            until_ms: 1_000 + NO_SUBSCRIPTION_MS,
        };
        assert_eq!(active(&dir, 2_000), Some(want));
        // A new process has an empty cache and reads the file.
        CACHE.lock().unwrap().remove(&dir);
        assert_eq!(active(&dir, 2_000), Some(want));
        assert_eq!(active(&dir, want.until_ms), None, "the window ended");
        clear(&dir);
        CACHE.lock().unwrap().remove(&dir);
        assert_eq!(active(&dir, 2_000), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_api_key_is_never_a_grok_account_skip() {
        let dir = crate::harness::test_dir("grok-skip-key");
        forget_for_test(&dir);
        note_failure(&dir, &key_offer(403, TIER), false, 1_000);
        assert_eq!(active(&dir, 1_001), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn demote_turns_a_plan_into_no_sign_in_only_with_another_route() {
        let mut plan = Registry::default();
        plan.entitlement.credential = Credential::Plan;
        assert!(!demote(&mut plan, false, true));
        assert_eq!(plan.entitlement.credential, Credential::Plan);
        assert!(!demote(&mut plan, true, false));
        assert_eq!(plan.entitlement.credential, Credential::Plan);
        assert!(demote(&mut plan, true, true));
        assert_eq!(plan.entitlement.credential, Credential::None);
        let mut key = Registry::default();
        key.entitlement.credential = Credential::ApiKey;
        assert!(!demote(&mut key, true, true));
        assert_eq!(key.entitlement.credential, Credential::ApiKey);
    }
}
