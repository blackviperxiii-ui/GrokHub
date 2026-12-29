//! The gate every free OpenRouter request leaves through. The three places a
//! provider request reaches the wire (`providers::call_model`, `stream_model`
//! and `probe_model`) ask [`admit`] first, so a retry, a fallback, a helper, a
//! summary and a chat step all draw on the one budget
//! ([`nyx_core::model_registry::free_budget`]). Paid and local requests never
//! come here.
//!
//! What a failure means is read here too ([`failed`]). OpenRouter's own limit
//! sends the same request back through the gate ([`again`]); a busy provider
//! moves the step to the next free model (`live`). Both spend from the step's
//! [`STEP_RETRIES`], and nothing outside retries on top. Neither ever ends on
//! a paid model.

use std::cell::{Cell, RefCell};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_core::model_registry::free_budget::{
    self, Fault, FreeStop, Lane, Verdict, JITTER_FROM_MS, JITTER_TO_MS,
};

use nyx_core::model_registry::discover::split_provider_model;

use super::providers::{is_free_model, openrouter, Provider};
use super::{cost_aware, quota};
use crate::client::{CancelToken, ClientError, StreamEvent};
use crate::harness::Origin;

/// Requests one step may send after its first, whatever they are for.
const STEP_RETRIES: u8 = 2;
/// The longest a request waits at the gate. Past it the turn stops and says
/// so: a message must not leave long after the person walked away.
const LONGEST_WAIT_MS: u64 = 5 * 60_000;
/// How often a waiting request looks again, which also keeps its place.
const LOOK_MS: u64 = 1_000;
/// The longest a request stands in line while another model could answer.
const SHORT_QUEUE_MS: u64 = 3_000;
/// A shorter wait for a turn in the queue isn't worth a line in the chat.
const TELL_FROM_MS: u64 = 3_000;

/// What a step has left.
#[derive(Clone)]
struct Step {
    retries: u8,
    /// It has waited a pause of the whole pool out, which it does once.
    waited: bool,
    routed: Option<Routed>,
    /// Why the free lane was left. The step never comes back to it.
    left: Option<cost_aware::Reason>,
}

/// The router, not the person, gave the step to a free model.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Routed {
    /// Someone else can take the step, so it never waits for this one.
    pub(crate) escape: bool,
    pub(crate) private: bool,
    /// The free models that are up to the step.
    pub(crate) able: Vec<String>,
}

thread_local! {
    static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
    static URGENT: Cell<bool> = const { Cell::new(false) };
    static CUT: Cell<bool> = const { Cell::new(false) };
}

/// One step's retries, shared by the calls under it on this thread.
pub(crate) struct StepScope {
    outer: Option<Step>,
}

impl StepScope {
    /// The step already under way on this thread, or one for this call alone.
    pub(crate) fn enter_if_none() -> Option<Self> {
        STEP.with_borrow(Option::is_none).then(Self::enter)
    }

    pub(crate) fn enter() -> Self {
        Self {
            outer: STEP.with(|s| {
                s.replace(Some(Step {
                    retries: STEP_RETRIES,
                    waited: false,
                    routed: None,
                    left: None,
                }))
            }),
        }
    }
}

impl Drop for StepScope {
    fn drop(&mut self) {
        STEP.set(self.outer.take());
    }
}

/// The step goes to where `placed` says next.
pub(crate) fn note_placed(placed: Option<&cost_aware::Placed>) {
    let routed = placed.filter(|p| p.on_free_lane()).map(|p| Routed {
        escape: p.escape,
        private: p.private,
        able: p.able.clone(),
    });
    STEP.with_borrow_mut(|s| {
        if let Some(step) = s {
            step.routed = routed;
        }
    });
}

/// Set while the step under way is with a free model the router picked.
pub(crate) fn routed() -> Option<Routed> {
    STEP.with_borrow(|s| s.as_ref().and_then(|step| step.routed.clone()))
}

/// The free lane failed this step, so the router looks past it.
pub(crate) fn leave_lane(reason: cost_aware::Reason) {
    STEP.with_borrow_mut(|s| {
        if let Some(step) = s {
            step.routed = None;
            step.left = Some(reason);
        }
    });
}

/// Why this step left the free lane, once it did.
pub(crate) fn left_lane() -> Option<cost_aware::Reason> {
    STEP.with_borrow(|s| s.as_ref().and_then(|step| step.left))
}

/// Whether a step the router put on a free model goes on elsewhere after
/// `err`: anything but a stop and a refusal, when someone else can take it.
pub(crate) fn lane_moves_on(err: &ClientError) -> bool {
    routed().is_some_and(|r| r.escape)
        && !matches!(err, ClientError::Cancelled | ClientError::Refused { .. })
}

/// Spend one of the step's retries. A call outside any step has none.
pub(crate) fn take_retry() -> bool {
    STEP.with_borrow_mut(|s| match s {
        Some(step) if step.retries > 0 => {
            step.retries -= 1;
            true
        }
        _ => false,
    })
}

/// A free model stopped partway through an answer the chat already shows.
pub(super) fn note_cut() {
    CUT.with(|c| c.set(true));
}

/// Whether that is how the last call on this thread ended. Told once.
pub(crate) fn take_cut() -> bool {
    CUT.with(|c| c.replace(false))
}

/// The step's one wait for the whole pool.
fn take_wait() -> bool {
    let waited = STEP.with_borrow(|s| s.as_ref().is_none_or(|step| step.waited));
    if waited || !take_retry() {
        return false;
    }
    STEP.with_borrow_mut(|s| {
        if let Some(step) = s {
            step.waited = true;
        }
    });
    true
}

/// The turn on this thread can't go on without the summary it is asking for,
/// so the summary counts as the person's request, not as background work.
pub(crate) struct UrgentSummary {
    outer: bool,
}

impl UrgentSummary {
    pub(crate) fn enter() -> Self {
        Self {
            outer: URGENT.with(|u| u.replace(true)),
        }
    }
}

impl Drop for UrgentSummary {
    fn drop(&mut self) {
        URGENT.with(|u| u.set(self.outer));
    }
}

/// Whose request a call of `class` on this thread is.
fn lane(class: &str) -> Lane {
    let class = class.trim();
    let started_itself = matches!(
        crate::harness::current_origin(),
        Origin::Automation | Origin::Proactive | Origin::SelfManage
    );
    let urgent = class == super::CLASS_COMPACT && URGENT.with(Cell::get);
    if started_itself || class.starts_with("eval:") || (class.starts_with("background:") && !urgent)
    {
        Lane::Background
    } else {
        Lane::Interactive
    }
}

/// A request on its way, counted. Dropping it says it came back.
pub(crate) struct Sent {
    config_dir: PathBuf,
    id: u64,
    /// It didn't go at once, so what was checked before may have changed.
    pub(crate) waited: bool,
}

impl Sent {
    /// It won't be sent after all, so it costs nothing.
    pub(crate) fn take_back(self) {
        free_budget::change(&self.config_dir, |b| b.take_back(self.id));
    }

    /// The free model answered.
    pub(crate) fn answered(self) {
        let owed = free_budget::change(&self.config_dir, |b| {
            let owed = b.no_credit();
            b.answered();
            owed
        });
        if owed {
            quota::note_credit_back(&self.config_dir);
        }
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        free_budget::change(&self.config_dir, |b| b.finish(self.id));
    }
}

/// Wait until one free request may leave, and count it. `sink` hears how long
/// a wait worth mentioning takes. A stop costs nothing.
pub(crate) fn admit(
    config_dir: &Path,
    p: &Provider,
    class: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
) -> Result<Sent, ClientError> {
    let id = RandomState::new().hash_one(std::process::id());
    let lane = lane(class);
    let since = clock::now();
    let mut told_until = 0;
    let mut read_again = false;
    let mut waited = false;
    let quit = |why: ClientError| {
        free_budget::change(config_dir, |b| b.leave(id));
        Err(why)
    };
    read_the_day_soon(config_dir, p);
    loop {
        if cancel.is_cancelled() {
            return quit(ClientError::Cancelled);
        }
        let now = clock::now();
        match free_budget::change(config_dir, |b| b.admit(id, lane, now)) {
            Verdict::Go => {
                return Ok(Sent {
                    config_dir: config_dir.to_path_buf(),
                    id,
                    waited,
                });
            }
            // The count is partly this app's own. Ask before ending a turn on it.
            Verdict::Stop(FreeStop::DailyCap { .. }) if !read_again => {
                read_again = true;
                waited = true;
                quota::sync_free_day(config_dir, p, false, now, cancel);
            }
            Verdict::Stop(stop) => return quit(ClientError::FreePool(stop)),
            Verdict::Wait { ms, asked } => {
                let until_ms = now + ms;
                // A turn in the queue is seconds; a pause is not worth it
                // when another model can answer now.
                let elsewhere =
                    routed().is_some_and(|r| r.escape) && (asked || ms > SHORT_QUEUE_MS);
                if elsewhere || until_ms - since > LONGEST_WAIT_MS {
                    return quit(ClientError::FreePool(FreeStop::Busy { until_ms }));
                }
                if (asked || ms >= TELL_FROM_MS) && until_ms > told_until + LOOK_MS {
                    told_until = until_ms;
                    sink(StreamEvent::RateWait(Duration::from_millis(ms)));
                }
                waited = true;
                if !clock::sleep(ms.min(LOOK_MS), cancel) {
                    return quit(ClientError::Cancelled);
                }
            }
        }
    }
}

/// What a failed free request means. `None` when it isn't a limit, and the
/// error is read like any provider's.
pub(crate) fn failed(
    config_dir: &Path,
    p: &Provider,
    status: u16,
    body: &str,
    headers: &[(String, String)],
    cancel: &CancelToken,
) -> Option<ClientError> {
    let now = clock::now();
    let fault = free_budget::classify(status, body, headers, now)?;
    free_budget::change(config_dir, |b| b.note(fault, now, jitter_ms()));
    Some(match fault {
        Fault::Upstream { rest_ms } => ClientError::FreeModelBusy { rest_ms },
        Fault::NoCredit => ClientError::FreePool(FreeStop::NoCredit),
        Fault::DailyCap | Fault::Platform { .. } | Fault::CreditHeld { .. } => {
            // The account knows whether that was the minute or the day.
            quota::sync_free_day(config_dir, p, true, now, cancel);
            let budget = free_budget::load(config_dir);
            ClientError::FreePool(budget.stopped(Lane::Interactive, now).unwrap_or(
                FreeStop::Busy {
                    until_ms: budget.paused_until(now).unwrap_or(now),
                },
            ))
        }
    })
}

/// Whether a call that ended in `err` goes through the gate once more, where
/// it waits the pause out.
pub(crate) fn again(err: &ClientError, cancel: &CancelToken) -> bool {
    matches!(err, ClientError::FreePool(FreeStop::Busy { until_ms })
        if until_ms.saturating_sub(clock::now()) <= LONGEST_WAIT_MS)
        && !cancel.is_cancelled()
        && !routed().is_some_and(|r| r.escape)
        && take_wait()
}

/// Whether a step that began on the free OpenRouter model `from` may go on
/// with `to`. Never on anything that bills: the person asked for free. A Grok
/// or ChatGPT plan is already paid for (`xai_plan`: xAI is reached through the
/// plan's sign-in, not a key).
pub(crate) fn may_follow(from: &str, to: &str, xai_plan: bool) -> bool {
    if !is_free_openrouter(from) {
        return true;
    }
    match split_provider_model(to) {
        _ if super::local::is_local(to) || crate::chatgpt_plan::is_model(to) => true,
        Some(_) => is_free_openrouter(to),
        None => xai_plan,
    }
}

/// What may take a step over from `from`, which failed. Another free
/// OpenRouter model costs one of the step's retries.
pub(crate) fn follower(from: &str, xai_plan: bool) -> impl Fn(&str) -> bool + use<> {
    // The router chose free to save money, not the person: once the lane is
    // left, anything but another free model may finish the step.
    let left = left_lane().is_some();
    let retry = is_free_openrouter(from) && !left && take_retry();
    let from = from.to_string();
    move |to| {
        if left {
            return !is_free_openrouter(to);
        }
        may_follow(&from, to, xai_plan)
            && (retry || !is_free_openrouter(&from) || !is_free_openrouter(to))
    }
}

/// A free model reached through OpenRouter.
pub(crate) fn is_free_openrouter(model: &str) -> bool {
    split_provider_model(model).is_some_and(|(p, m)| p == openrouter::ID && is_free_model(m))
}

/// Every free model asked was busy, or the step's retries are spent.
pub(crate) fn gave_up(err: ClientError) -> ClientError {
    match err {
        ClientError::FreeModelBusy { rest_ms } => ClientError::FreePool(FreeStop::Busy {
            until_ms: clock::now() + rest_ms,
        }),
        other => other,
    }
}

/// Why the free models can't take the person's message now, when OpenRouter
/// is connected. Asked when the router found nothing that can.
pub(crate) fn stopped(config_dir: &Path, now_ms: u64) -> Option<FreeStop> {
    if openrouter::link(config_dir) != openrouter::Link::On {
        return None;
    }
    let budget = free_budget::load(config_dir);
    let today = budget.snapshot(now_ms);
    if today.no_credit || today.daily_cap {
        budget.stopped(Lane::Interactive, now_ms)
    } else {
        None
    }
}

/// Before the router looks: a day that is used up only by this app's count is
/// read again, or the router would pass over free models that still have room.
/// At most once a minute, and never again today once OpenRouter agrees.
pub(super) fn settle_day(config_dir: &Path, cancel: &CancelToken) {
    let now = clock::now();
    let budget = free_budget::load(config_dir);
    if !budget.cap_is_a_guess(now)
        || !budget.sync_due(now)
        || crate::code_panel::app_wide_local_only(config_dir)
        || openrouter::link(config_dir) != openrouter::Link::On
    {
        return;
    }
    if let Some(p) = super::providers::provider(config_dir, openrouter::ID) {
        quota::sync_free_day(config_dir, &p, false, now, cancel);
    }
}

/// Read the day in the background when the last read is a minute old. The
/// request at the gate doesn't wait for it.
fn read_the_day_soon(config_dir: &Path, p: &Provider) {
    if !clock::reads_the_day() {
        return;
    }
    let now = clock::now();
    if !free_budget::load(config_dir).sync_due(now) {
        return;
    }
    let (dir, p) = (config_dir.to_path_buf(), p.clone());
    let read = move || quota::sync_free_day(&dir, &p, false, now, &CancelToken::new());
    if cfg!(test) {
        read();
    } else {
        std::thread::spawn(read);
    }
}

fn jitter_ms() -> u64 {
    JITTER_FROM_MS + RandomState::new().hash_one(0_u8) % (JITTER_TO_MS - JITTER_FROM_MS + 1)
}

/// The time and the waiting. A test can put a clock of its own in, which
/// jumps ahead when the gate waits.
pub(crate) mod clock {
    use super::CancelToken;
    use std::time::Duration;

    /// What happens once the clock gets to a time.
    #[cfg(test)]
    type Later = (u64, Box<dyn FnOnce()>);

    #[cfg(test)]
    thread_local! {
        static FAKE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
        static LATER: std::cell::RefCell<Option<Later>> = const { std::cell::RefCell::new(None) };
    }

    pub(crate) fn now() -> u64 {
        #[cfg(test)]
        if let Some(at) = FAKE.with(std::cell::Cell::get) {
            return at;
        }
        nyx_core::now_ms()
    }

    /// False when `cancel` ended the wait.
    pub(super) fn sleep(ms: u64, cancel: &CancelToken) -> bool {
        #[cfg(test)]
        if let Some(at) = FAKE.with(std::cell::Cell::get) {
            FAKE.with(|f| f.set(Some(at + ms)));
            let due = LATER.with(|l| l.borrow_mut().take_if(|(when, _)| at + ms >= *when));
            if let Some((_, happens)) = due {
                happens();
            }
            return !cancel.is_cancelled();
        }
        crate::route::live::wait_short_retry(Duration::from_millis(ms), cancel)
    }

    /// Tests that don't drive this clock don't expect a read of the account.
    pub(super) fn reads_the_day() -> bool {
        #[cfg(test)]
        return FAKE.with(std::cell::Cell::get).is_some();
        #[cfg(not(test))]
        true
    }

    #[cfg(test)]
    pub(crate) struct FakeClock;

    #[cfg(test)]
    impl FakeClock {
        pub(crate) fn at(now_ms: u64) -> Self {
            FAKE.with(|f| f.set(Some(now_ms)));
            Self
        }

        /// The person presses Stop once the clock gets to `at_ms`.
        pub(crate) fn stop_at(&self, at_ms: u64, token: &CancelToken) {
            let token = token.clone();
            self.then_at(at_ms, move || token.cancel());
        }

        /// `happens` once the clock gets to `at_ms`.
        pub(crate) fn then_at(&self, at_ms: u64, happens: impl FnOnce() + 'static) {
            LATER.with(|l| *l.borrow_mut() = Some((at_ms, Box::new(happens))));
        }
    }

    #[cfg(test)]
    impl Drop for FakeClock {
        fn drop(&mut self) {
            FAKE.with(|f| f.set(None));
            LATER.with(|l| *l.borrow_mut() = None);
        }
    }
}

#[cfg(test)]
#[path = "free_gate_tests.rs"]
mod tests;
