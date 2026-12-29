//! The one budget every free OpenRouter request draws on, shared by all of
//! this app's windows and processes through `models/free_budget.json`.
//!
//! OpenRouter allows [`PER_MINUTE`] free requests a minute and a number a day
//! (50, or 1,000 once the account has bought credit) that only its own
//! `GET /api/v1/key` knows. [`FreeBudget::admit`] decides whether a request may
//! leave now, and counts it before it does. A fifth of the day is kept for the
//! person's own messages ([`FreeBudget::reserve`]).
//!
//! Everything here is state and arithmetic on a clock passed in. The file is
//! read, changed and written under a lock file in one step ([`change`]); the
//! waiting and the requests happen in the agent crate with nothing held.
//! The file holds counts and times only: never the key, a model or a prompt.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::probe::DAY_MS;
use super::store::{models_dir, read_json, write_json};

pub const FREE_BUDGET_FILE: &str = "free_budget.json";
const LOCK_FILE: &str = "free_budget.lock";

/// Free requests OpenRouter takes in any 60 seconds.
pub const PER_MINUTE: usize = 20;
/// Background work waits once this many of them are used.
pub const BACKGROUND_PER_MINUTE: usize = 16;
pub const MINUTE_MS: u64 = 60_000;
/// How far apart requests go once the minute runs low.
pub const PACE_MS: u64 = MINUTE_MS / PER_MINUTE as u64;
/// The day's limit until OpenRouter has said what it is.
pub const FIRST_DAILY_LIMIT: u64 = 50;
/// The day is read again at most this often, unless a request failed.
pub const SYNC_EVERY_MS: u64 = 60_000;
/// A read that never came back stops counting as under way after this.
const SYNC_LOST_MS: u64 = 30_000;
/// A request whose end was never noted (the app was closed) is over by then.
const CALL_LOST_MS: u64 = 15 * MINUTE_MS;
/// Someone who stopped asking for a turn has left the queue.
const WAITER_LOST_MS: u64 = 3_000;
/// How soon someone behind another in the queue looks again.
const BEHIND_MS: u64 = 200;
/// How long a model rests when its own provider was busy and named no time.
const UPSTREAM_REST_MS: u64 = 60_000;
/// Backoff when OpenRouter names no time: 2 s doubling up to a minute.
const BACKOFF_FIRST_MS: u64 = 2_000;
const BACKOFF_LAST_MS: u64 = 60_000;
/// The jitter after OpenRouter's own reset time, so windows don't all return
/// in the same instant.
pub const JITTER_FROM_MS: u64 = 250;
pub const JITTER_TO_MS: u64 = 1_000;

/// Whose request it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// The person is waiting for it.
    Interactive,
    Background,
}

/// Why no free request can go out now, however long the call waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreeStop {
    /// The day's requests are used. They come back at `until_ms`, 00:00 UTC.
    DailyCap { until_ms: u64 },
    /// Background work only: the rest of the day is kept for the person.
    Reserve,
    /// The account owes credit, which stops free models too.
    NoCredit,
    /// OpenRouter kept answering "busy", or asked for a long pause.
    Busy { until_ms: u64 },
}

impl FreeStop {
    /// The line the chat shows. The window knows these lines and adds the
    /// local time and the buttons (`ui/src/features/openrouter-free/stop.ts`).
    pub fn message(self) -> &'static str {
        match self {
            Self::DailyCap { .. } => "Today's free OpenRouter requests are used up. Your message is kept.",
            Self::Reserve => "The rest of today's free OpenRouter requests are kept for your own messages.",
            Self::NoCredit => "OpenRouter says this account owes credit, so its free models are paused too. Your message is kept.",
            Self::Busy { .. } => "OpenRouter's free models are busy right now. Your message is kept.",
        }
    }
}

/// What a failed free request says about the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    DailyCap,
    /// OpenRouter's own limit: everyone waits, no other model helps.
    Platform {
        /// Unix ms it named, jitter not included.
        reset_at_ms: Option<u64>,
        retry_after_ms: Option<u64>,
    },
    /// Only this model's provider is busy.
    Upstream {
        rest_ms: u64,
    },
    /// 402: the account owes credit.
    NoCredit,
    /// 402 with a `Retry-After`: requests under way hold the balance.
    CreditHeld {
        retry_after_ms: u64,
    },
}

/// Read a failed answer. `body` is the whole error answer, `headers` its
/// headers; OpenRouter repeats both inside the body when it fails partway
/// through an answer that began with HTTP 200. `None` when it isn't a limit.
pub fn classify(
    status: u16,
    body: &str,
    headers: &[(String, String)],
    now_ms: u64,
) -> Option<Fault> {
    if !matches!(status, 402 | 429) {
        return None;
    }
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let error = &v["error"];
    let meta = &error["metadata"];
    let header = |name: &str| -> Option<u64> {
        let sent = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.trim().parse().ok());
        sent.or_else(|| {
            let (_, v) = meta["headers"]
                .as_object()?
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))?;
            v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
        })
    };
    let retry_after_ms = header("retry-after")
        .filter(|s| *s > 0)
        .map(|s| s.saturating_mul(1_000));
    if status == 402 {
        return Some(match retry_after_ms {
            Some(retry_after_ms) => Fault::CreditHeld { retry_after_ms },
            None => Fault::NoCredit,
        });
    }
    let message = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let reset_at_ms = header("x-ratelimit-reset").filter(|at| *at > now_ms);
    let day_end = next_utc_midnight(now_ms);
    let resets_with_the_day = reset_at_ms
        .is_some_and(|at| at.abs_diff(day_end) <= MINUTE_MS && at - now_ms > 5 * MINUTE_MS);
    if message.contains("per-day") || message.contains("daily limit") || resets_with_the_day {
        return Some(Fault::DailyCap);
    }
    let from_provider = !meta["provider_code"].is_null() || !meta["provider_name"].is_null();
    if reset_at_ms.is_none() && from_provider {
        return Some(Fault::Upstream {
            rest_ms: retry_after_ms.unwrap_or(UPSTREAM_REST_MS),
        });
    }
    Some(Fault::Platform {
        reset_at_ms,
        retry_after_ms,
    })
}

/// 2 s, 4 s, 8 s … 60 s for the `strike`th failure in a row (from 1).
pub fn backoff_ms(strike: u32) -> u64 {
    BACKOFF_FIRST_MS
        .checked_shl(strike.saturating_sub(1).min(16))
        .unwrap_or(BACKOFF_LAST_MS)
        .min(BACKOFF_LAST_MS)
}

/// The day of free requests ends at 00:00 UTC, whatever the local clock does.
pub fn next_utc_midnight(now_ms: u64) -> u64 {
    (now_ms / DAY_MS + 1) * DAY_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Call {
    id: u64,
    at_ms: u64,
    #[serde(default)]
    done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Waiter {
    id: u64,
    lane: Lane,
    since_ms: u64,
    seen_ms: u64,
}

/// The answer to one [`FreeBudget::admit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Counted. Send it now, then say how it ended ([`FreeBudget::finish`]).
    Go,
    /// Ask again in `ms`. `asked` when OpenRouter asked for the pause.
    Wait {
        ms: u64,
        asked: bool,
    },
    Stop(FreeStop),
}

/// What `/key` said about the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayRead {
    pub used: u64,
    pub limit: u64,
    pub remaining: u64,
}

/// What Settings and the composer show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub used: u64,
    pub limit: u64,
    /// OpenRouter itself has said both numbers today.
    pub known: bool,
    pub reserve: u64,
    pub reset_at_ms: u64,
    pub minute_used: usize,
    /// OpenRouter asked everyone to wait until then (0 = no).
    pub paused_until_ms: u64,
    pub daily_cap: bool,
    pub no_credit: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FreeBudget {
    /// The UTC day `used` counts.
    day: u64,
    /// The server's count, plus what left here since it was read.
    used: u64,
    /// The server's limit, once it said one.
    limit: Option<u64>,
    /// When the server last said how the day stands.
    synced_at_ms: u64,
    /// The read under way began then (0 = none).
    syncing_since_ms: u64,
    /// The last read began then, whatever came of it.
    sync_tried_ms: u64,
    calls: Vec<Call>,
    waiting: Vec<Waiter>,
    /// OpenRouter asked everyone to wait until then.
    paused_until_ms: u64,
    /// The server said the day is used up; free models are back then.
    capped_until_ms: u64,
    /// Failures in a row that named no time, for the backoff.
    strikes: u32,
    no_credit: bool,
    /// "Check again" was clicked: one request may try although `no_credit`.
    credit_try: bool,
}

impl FreeBudget {
    /// Forget what is over: the past day, old requests, people who left.
    fn roll(&mut self, now_ms: u64) {
        let day = now_ms / DAY_MS;
        if self.day != day {
            self.day = day;
            self.used = 0;
            self.synced_at_ms = 0;
        }
        // Another window may have written a moment after `now_ms` was read. A
        // time further ahead is from before the clock was set back.
        let near = |at: u64| at <= now_ms + MINUTE_MS;
        let age = |at: u64| now_ms.saturating_sub(at);
        self.calls.retain(|c| {
            let keep = if c.done { MINUTE_MS } else { CALL_LOST_MS };
            near(c.at_ms) && age(c.at_ms) < keep
        });
        self.waiting
            .retain(|w| near(w.seen_ms) && age(w.seen_ms) < WAITER_LOST_MS);
        if !near(self.syncing_since_ms) || age(self.syncing_since_ms) >= SYNC_LOST_MS {
            self.syncing_since_ms = 0;
        }
        if self.capped_until_ms <= now_ms || self.capped_until_ms > next_utc_midnight(now_ms) {
            self.capped_until_ms = 0;
        }
        if self.paused_until_ms <= now_ms || self.paused_until_ms - now_ms > DAY_MS {
            self.paused_until_ms = 0;
        }
    }

    fn limit(&self) -> u64 {
        self.limit.unwrap_or(FIRST_DAILY_LIMIT)
    }

    /// The part of the day kept for the person's own messages: a fifth.
    pub fn reserve(&self) -> u64 {
        self.limit() / 5
    }

    fn minute<'a>(&'a self, now_ms: u64) -> impl Iterator<Item = u64> + 'a {
        self.calls
            .iter()
            .map(|c| c.at_ms)
            .filter(move |at| now_ms.saturating_sub(*at) < MINUTE_MS)
    }

    /// Why nothing free can leave for `lane`, however long it waits.
    pub fn stopped(&self, lane: Lane, now_ms: u64) -> Option<FreeStop> {
        if self.no_credit && !(self.credit_try && lane == Lane::Interactive) {
            return Some(FreeStop::NoCredit);
        }
        if self.capped_until_ms > now_ms || self.used >= self.limit() {
            return Some(FreeStop::DailyCap {
                until_ms: next_utc_midnight(now_ms),
            });
        }
        let left = self.limit() - self.used;
        (lane == Lane::Background && left <= self.reserve()).then_some(FreeStop::Reserve)
    }

    /// May request `id` leave now? A `Go` has already counted it, against the
    /// minute and the day. A `Wait` keeps its place in the queue as long as it
    /// asks again within a few seconds.
    pub fn admit(&mut self, id: u64, lane: Lane, now_ms: u64) -> Verdict {
        self.roll(now_ms);
        if let Some(stop) = self.stopped(lane, now_ms) {
            self.leave(id);
            return Verdict::Stop(stop);
        }
        match self.waiting.iter_mut().find(|w| w.id == id) {
            Some(w) => w.seen_ms = now_ms,
            None => self.waiting.push(Waiter {
                id,
                lane,
                since_ms: now_ms,
                seen_ms: now_ms,
            }),
        }
        if self.paused_until_ms > now_ms {
            return Verdict::Wait {
                ms: self.paused_until_ms - now_ms,
                asked: true,
            };
        }
        let mut sent: Vec<u64> = self.minute(now_ms).collect();
        sent.sort_unstable();
        let most = match lane {
            Lane::Interactive => PER_MINUTE,
            Lane::Background => BACKGROUND_PER_MINUTE,
        };
        if sent.len() >= most {
            // Room comes when enough of the oldest are a minute old.
            let oldest = sent[sent.len() - most];
            return Verdict::Wait {
                ms: oldest + MINUTE_MS - now_ms,
                asked: false,
            };
        }
        if sent.len() >= BACKGROUND_PER_MINUTE
            && let Some(last) = sent.last()
            && now_ms.saturating_sub(*last) < PACE_MS
        {
            return Verdict::Wait {
                ms: last + PACE_MS - now_ms,
                asked: false,
            };
        }
        let place = |w: &Waiter| (w.lane, w.since_ms, w.id);
        let mine = self.waiting.iter().find(|w| w.id == id).map(place);
        if self.waiting.iter().map(place).min() < mine {
            return Verdict::Wait {
                ms: BEHIND_MS,
                asked: false,
            };
        }
        self.leave(id);
        if lane == Lane::Interactive {
            self.credit_try = false;
        }
        self.used += 1;
        self.calls.push(Call {
            id,
            at_ms: now_ms,
            done: false,
        });
        Verdict::Go
    }

    /// `id` gave up waiting. Nothing was counted for it.
    pub fn leave(&mut self, id: u64) {
        self.waiting.retain(|w| w.id != id);
    }

    /// Request `id` was let go but never sent.
    pub fn take_back(&mut self, id: u64) {
        if let Some(at) = self.calls.iter().position(|c| c.id == id) {
            self.calls.remove(at);
            self.used = self.used.saturating_sub(1);
        }
    }

    /// Request `id` came back, whatever it said.
    pub fn finish(&mut self, id: u64) {
        if let Some(c) = self.calls.iter_mut().find(|c| c.id == id) {
            c.done = true;
        }
    }

    /// A free model answered: the pool works and the account may use it.
    pub fn answered(&mut self) {
        self.strikes = 0;
        self.no_credit = false;
        self.credit_try = false;
    }

    /// Take in what a failure said. `jitter_ms` is spread over
    /// [`JITTER_FROM_MS`]..=[`JITTER_TO_MS`].
    pub fn note(&mut self, fault: Fault, now_ms: u64, jitter_ms: u64) {
        self.roll(now_ms);
        let pause = |budget: &mut Self, until: u64| {
            budget.paused_until_ms = budget.paused_until_ms.max(until);
        };
        match fault {
            Fault::DailyCap => self.capped_until_ms = next_utc_midnight(now_ms),
            Fault::Platform {
                reset_at_ms: Some(at),
                ..
            } => pause(self, at.saturating_add(jitter_ms)),
            Fault::Platform {
                retry_after_ms: Some(ms),
                ..
            }
            | Fault::CreditHeld { retry_after_ms: ms } => pause(self, now_ms.saturating_add(ms)),
            Fault::Platform { .. } => {
                self.strikes = self.strikes.saturating_add(1);
                pause(self, now_ms + backoff_ms(self.strikes) + jitter_ms);
            }
            Fault::Upstream { .. } => {}
            Fault::NoCredit => {
                self.no_credit = true;
                self.credit_try = false;
            }
        }
    }

    /// "Check again": let the person's next request try the account once.
    pub fn allow_credit_try(&mut self) {
        self.credit_try = self.no_credit;
    }

    /// The person asked for one try, and it hasn't gone out yet.
    pub fn credit_try(&self) -> bool {
        self.credit_try
    }

    /// The account owes credit, as far as anyone has heard.
    pub fn no_credit(&self) -> bool {
        self.no_credit
    }

    /// When OpenRouter's pause ends, if it is on one.
    pub fn paused_until(&self, now_ms: u64) -> Option<u64> {
        (self.paused_until_ms > now_ms).then_some(self.paused_until_ms)
    }

    /// The day is used up by this app's own count alone. OpenRouter hasn't
    /// said so, and its next answer may be lower.
    pub fn cap_is_a_guess(&self, now_ms: u64) -> bool {
        let mut b = self.clone();
        b.roll(now_ms);
        b.capped_until_ms <= now_ms && b.used >= b.limit()
    }

    /// Nobody has asked how the day stands for a minute.
    pub fn sync_due(&self, now_ms: u64) -> bool {
        now_ms.abs_diff(self.sync_tried_ms) >= SYNC_EVERY_MS
    }

    /// Take the one read of the day that may be under way. False when it is
    /// taken, or when nothing failed (`after_error`) and none is due.
    pub fn begin_sync(&mut self, after_error: bool, now_ms: u64) -> bool {
        self.roll(now_ms);
        if self.syncing_since_ms != 0 || !(after_error || self.sync_due(now_ms)) {
            return false;
        }
        self.syncing_since_ms = now_ms;
        self.sync_tried_ms = now_ms;
        true
    }

    /// The read is back. What left after it was asked for, or is still under
    /// way, may be missing from the server's count, so it is added on top; the
    /// next read settles it.
    pub fn end_sync(&mut self, read: Option<DayRead>, now_ms: u64) {
        let asked_at = std::mem::take(&mut self.syncing_since_ms);
        self.roll(now_ms);
        let Some(read) = read else { return };
        if asked_at / DAY_MS != self.day {
            return;
        }
        let missing = self
            .calls
            .iter()
            .filter(|c| c.at_ms / DAY_MS == self.day && (c.at_ms >= asked_at || !c.done))
            .count() as u64;
        // The count can lag behind a refusal, so only a bigger day ends one.
        let grew = self.limit.is_some_and(|limit| read.limit > limit);
        self.limit = Some(read.limit);
        self.used = read.used.max(read.limit.saturating_sub(read.remaining)) + missing;
        self.synced_at_ms = now_ms;
        if read.remaining == 0 {
            self.capped_until_ms = next_utc_midnight(now_ms);
        } else if grew {
            self.capped_until_ms = 0;
        }
    }

    /// Another key, or none: what the old account said no longer counts. The
    /// minute stays, since the key may well be the same person's.
    pub fn new_account(&mut self) {
        *self = Self {
            calls: std::mem::take(&mut self.calls),
            ..Self::default()
        };
    }

    pub fn snapshot(&self, now_ms: u64) -> Snapshot {
        let mut b = self.clone();
        b.roll(now_ms);
        let limit = b.limit();
        let daily_cap = b.capped_until_ms > now_ms || b.used >= limit;
        Snapshot {
            used: if daily_cap { limit } else { b.used },
            limit,
            known: b.synced_at_ms > 0,
            reserve: b.reserve(),
            reset_at_ms: next_utc_midnight(now_ms),
            minute_used: b.minute(now_ms).count(),
            paused_until_ms: b.paused_until_ms,
            daily_cap,
            no_credit: b.no_credit,
        }
    }
}

/// What the file says, without changing it.
pub fn load(config_dir: &Path) -> FreeBudget {
    let _lock = hold_lock(config_dir, false);
    read_json(&models_dir(config_dir).join(FREE_BUDGET_FILE)).unwrap_or_default()
}

/// Read, change and write the budget as one step, alone among every window
/// and process. `f` must not wait for anything: the lock is held through it.
pub fn change<R>(config_dir: &Path, f: impl FnOnce(&mut FreeBudget) -> R) -> R {
    let _lock = hold_lock(config_dir, true);
    let path = models_dir(config_dir).join(FREE_BUDGET_FILE);
    let before: FreeBudget = read_json(&path).unwrap_or_default();
    let mut budget = before.clone();
    let out = f(&mut budget);
    if budget != before {
        let _ = write_json(&path, &budget);
    }
    out
}

/// A filesystem without locks still works, just unserialised.
fn hold_lock(config_dir: &Path, exclusive: bool) -> Option<fs::File> {
    let dir = models_dir(config_dir);
    if exclusive {
        fs::create_dir_all(&dir).ok()?;
    } else if !dir.is_dir() {
        return None;
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))
        .ok()?;
    let held = if exclusive { f.lock() } else { f.lock_shared() };
    held.ok().map(|()| f)
}

#[cfg(test)]
#[path = "free_budget_tests.rs"]
mod tests;
