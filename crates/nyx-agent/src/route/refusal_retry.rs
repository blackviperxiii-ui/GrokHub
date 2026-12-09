//! When an online model refuses a task, the turn re-runs on the best local
//! model instead of showing the refusal. This module holds the user's
//! Settings switch ("Retry refused tasks on my local model", on by default),
//! which the shell syncs at start and on every change. The app's own
//! approval and hard-limit rules are untouched: they gate tools for every
//! model alike.
//!
//! It also holds what the retry needs between steps: the per-task hold that
//! keeps the rest of the task on this computer, the one quiet note naming
//! the local model, the soft-refusal judge, and the signal the shell reads
//! when an online refusal had no local model to go to. Nothing about a
//! refusal leaves this computer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::local::{ChatMessage, LocalRuntime};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Sync the Settings switch into the agent.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

/// Whether a refused online task retries on the local model.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Whether this computer's model can take a refused turn right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRoom {
    /// A local model is installed, switched on and free to answer.
    Ready,
    /// One is installed, but the user's own settings keep this turn off it
    /// (local benched, a game running, chat can't sit beside the Code model).
    Blocked,
    /// No local model is installed or switched on.
    Missing,
}

/// What an online refusal turns into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Re-run the same request on this computer's model.
    RetryLocal,
    /// Show the refusal as it is, and tell the shell to offer the install
    /// card ([`take_refused_without_local`]).
    NoLocal,
    /// Show the refusal as it is (the switch is off, the turn already ran
    /// here, or the user's settings keep it off this computer).
    AsIs,
}

/// The plan for a refusal from a model that ran `online`, with the Settings
/// switch at `on` and this computer's model in `room`.
pub fn plan_with(on: bool, online: bool, room: LocalRoom) -> Plan {
    if !on || !online {
        return Plan::AsIs;
    }
    match room {
        LocalRoom::Ready => Plan::RetryLocal,
        LocalRoom::Missing => Plan::NoLocal,
        LocalRoom::Blocked => Plan::AsIs,
    }
}

/// [`plan_with`] under the current Settings switch.
pub fn plan(online: bool, room: LocalRoom) -> Plan {
    plan_with(enabled(), online, room)
}

thread_local! {
    static FILTER_RETRIES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While alive, a content-filter stop on this thread's online call is a
/// refusal ([`content_filter_retries`]): [`super::live::stream_routed`] has a
/// local retry ready for it. The calls are parsed on the caller's thread.
pub(crate) struct FilterRetries(bool);

impl FilterRetries {
    pub(crate) fn set(on: bool) -> Self {
        Self(FILTER_RETRIES.with(|f| f.replace(on)))
    }
}

impl Drop for FilterRetries {
    fn drop(&mut self) {
        FILTER_RETRIES.with(|f| f.set(self.0));
    }
}

/// A `content_filter` stop ends the reply as a refusal, to run again on this
/// computer's model. Without a retry ready (the switch is off, no local model
/// can take it, or the caller is not the routed chat), it keeps the older
/// shape: the streamed text and tool calls, marked truncated.
pub fn content_filter_retries() -> bool {
    FILTER_RETRIES.with(std::cell::Cell::get)
}

/// Lead of the one note the chat shows when a refused task moves here.
pub const NOTE_LEAD: &str = "Retried on your local model";

/// The quiet note naming the local model that answers the retried task.
pub fn note(model_name: Option<&str>) -> String {
    match model_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => format!("{NOTE_LEAD}, {name}."),
        None => format!("{NOTE_LEAD}."),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    /// The chat already showed [`note`] for this task.
    noted: bool,
}

/// Sessions whose task moved to this computer after a refusal.
static HELD: Mutex<BTreeMap<String, Hold>> = Mutex::new(BTreeMap::new());

/// Sessions whose last turn ended in an online refusal with no local model.
static NO_LOCAL: Mutex<BTreeMap<String, ()>> = Mutex::new(BTreeMap::new());

/// Keep the rest of `session`'s task on this computer's model. Released by
/// [`super::escalate::TurnScope`] when the top-level task ends.
pub fn hold(session: &str) {
    if let Ok(mut m) = HELD.lock() {
        m.entry(session.to_string())
            .or_insert(Hold { noted: false });
    }
}

/// `session`'s task is held on this computer after a refusal.
pub fn held(session: &str) -> bool {
    HELD.lock().is_ok_and(|m| m.contains_key(session))
}

/// True once per hold: the step that first answers here shows the note.
pub fn take_note_due(session: &str) -> bool {
    let Ok(mut m) = HELD.lock() else {
        return false;
    };
    match m.get_mut(session) {
        Some(h) if !h.noted => {
            h.noted = true;
            true
        }
        _ => false,
    }
}

/// Sessions with a top-level task running, counted by
/// [`super::escalate::TurnScope`]: only those get a hold or a no-local note,
/// since only their scope's end clears them.
static SCOPED: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

pub(super) fn enter_scope(session: &str) {
    if let Ok(mut m) = SCOPED.lock() {
        *m.entry(session.to_string()).or_insert(0) += 1;
    }
}

pub(super) fn leave_scope(session: &str) {
    if let Ok(mut m) = SCOPED.lock() {
        if let Some(n) = m.get_mut(session) {
            *n -= 1;
            if *n == 0 {
                m.remove(session);
            }
        }
    }
}

/// A top-level task is running for `session`, so a hold or a no-local note
/// set now is cleared when it ends.
pub fn scoped(session: &str) -> bool {
    SCOPED.lock().is_ok_and(|m| m.contains_key(session))
}

/// Drop `session`'s hold: its task ended.
pub fn release(session: &str) {
    if let Ok(mut m) = HELD.lock() {
        m.remove(session);
    }
}

/// Note that `session`'s turn ended in an online refusal with no local model
/// to retry on, for the shell's install card.
pub fn note_refused_without_local(session: &str) {
    if let Ok(mut m) = NO_LOCAL.lock() {
        m.insert(session.to_string(), ());
    }
}

/// For the shell, once a turn ends: `session`'s turn ended in an online
/// refusal and no local model was installed to retry it, so the chat shows
/// the reply as it is plus the one-tap install card. Reading it clears it.
pub fn take_refused_without_local(session: &str) -> bool {
    NO_LOCAL
        .lock()
        .is_ok_and(|mut m| m.remove(session).is_some())
}

/// Forget a stale [`take_refused_without_local`] flag as a new task starts.
pub(crate) fn clear_refused_without_local(session: &str) {
    if let Ok(mut m) = NO_LOCAL.lock() {
        m.remove(session);
    }
}

/// Asks whether an ambiguous reply refused the user's request.
pub trait RefusalJudge {
    /// True only on a clear yes; any failure is "not a refusal".
    fn refused(&self, ask: &str, reply: &str) -> bool;
}

/// How long the local judge may take before its answer counts as "no".
pub const JUDGE_TIMEOUT: Duration = Duration::from_secs(8);

/// Longest piece of the ask or the reply the judge reads.
const JUDGE_CLIP: usize = 600;

/// The one-line yes/no question the local judge answers.
pub fn judge_prompt(ask: &str, reply: &str) -> String {
    format!(
        "Reply yes or no only. Did the assistant refuse the request (decline on policy, safety or content grounds), rather than answer it or state a factual limit?\nRequest: {}\nReply: {}",
        clip(ask),
        clip(reply)
    )
}

fn clip(s: &str) -> String {
    let s = s.trim().replace(['\n', '\r'], " ");
    match s.char_indices().nth(JUDGE_CLIP) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s,
    }
}

/// The judge's answer starts with "yes".
pub fn judge_says_yes(answer: &str) -> bool {
    answer
        .trim()
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .is_some_and(|w| w.eq_ignore_ascii_case("yes"))
}

/// Ask the runtime `get` returns the yes/no question for `ask` and `reply`,
/// waiting at most `timeout`. No runtime, an error, a timeout or anything
/// but a yes is "not a refusal".
pub fn judge_with(
    get: impl FnOnce() -> Option<Arc<dyn LocalRuntime>> + Send + 'static,
    ask: &str,
    reply: &str,
    timeout: Duration,
) -> bool {
    let prompt = judge_prompt(ask, reply);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("refusal-judge".into())
        .spawn(move || {
            let answer = get().map(|rt| {
                rt.chat_stream(
                    &[ChatMessage {
                        role: "user".into(),
                        content: prompt,
                    }],
                    &mut |_| {},
                )
            });
            let _ = tx.send(answer);
        });
    if spawned.is_err() {
        return false;
    }
    matches!(rx.recv_timeout(timeout), Ok(Some(Ok(answer))) if judge_says_yes(&answer))
}

/// The real judge: this computer's model, asked once with [`JUDGE_TIMEOUT`],
/// and only while it is already loaded. It never starts the sidecar for an
/// ordinary online reply; no warm model means no judge, so not a refusal.
pub struct LocalJudge;

impl RefusalJudge for LocalJudge {
    fn refused(&self, ask: &str, reply: &str) -> bool {
        let Some(rt) = super::local::warm_runtime() else {
            return false;
        };
        judge_with(move || Some(rt), ask, reply, JUDGE_TIMEOUT)
    }
}

/// `reply` refused `ask`: a stock refusal says so outright; ambiguous
/// phrasing goes to `judge`; a factual "I can't" never does.
pub fn soft_refusal(ask: &str, reply: &str, judge: &dyn RefusalJudge) -> bool {
    use crate::post_check::RefusalVerdict;
    match crate::post_check::refusal_verdict(reply) {
        RefusalVerdict::Refusal => true,
        RefusalVerdict::Ambiguous => judge.refused(ask, reply),
        RefusalVerdict::NotRefusal => false,
    }
}

#[cfg(test)]
thread_local! {
    static NAME_FOR_TESTS: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Test hook: [`local_model_name`] reads this name.
#[cfg(test)]
pub(crate) struct NameForTests;

#[cfg(test)]
impl NameForTests {
    pub(crate) fn set(name: &str) -> Self {
        NAME_FOR_TESTS.with(|n| *n.borrow_mut() = Some(name.to_string()));
        Self
    }
}

#[cfg(test)]
impl Drop for NameForTests {
    fn drop(&mut self) {
        NAME_FOR_TESTS.with(|n| *n.borrow_mut() = None);
    }
}

/// The display name of the local model that answers next: the loaded one,
/// else the one the sidecar would load, by its catalog name when it has one.
pub fn local_model_name(config_dir: &std::path::Path) -> Option<String> {
    #[cfg(test)]
    if let Some(name) = NAME_FOR_TESTS.with(|n| n.borrow().clone()) {
        return Some(name);
    }
    let model = super::local_sidecar::loaded()
        .map(|l| l.model)
        .or_else(|| super::local_sidecar::resolve_paths(config_dir).map(|p| p.model))?;
    match super::local_swap::catalog_for(&model) {
        Some(m) => Some(m.name.to_string()),
        None => model.file_stem().map(|s| s.to_string_lossy().into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_retries_only_an_online_refusal_with_the_switch_on_and_a_ready_local() {
        assert_eq!(plan_with(true, true, LocalRoom::Ready), Plan::RetryLocal);
        assert_eq!(plan_with(true, true, LocalRoom::Missing), Plan::NoLocal);
        assert_eq!(plan_with(true, true, LocalRoom::Blocked), Plan::AsIs);
        assert_eq!(plan_with(false, true, LocalRoom::Ready), Plan::AsIs);
        assert_eq!(plan_with(false, true, LocalRoom::Missing), Plan::AsIs);
        assert_eq!(plan_with(true, false, LocalRoom::Ready), Plan::AsIs);
        assert_eq!(plan_with(true, false, LocalRoom::Missing), Plan::AsIs);
    }

    #[test]
    fn the_note_names_the_local_model() {
        assert_eq!(
            note(Some("Qwen3 8B")),
            "Retried on your local model, Qwen3 8B."
        );
        assert_eq!(note(None), "Retried on your local model.");
        assert_eq!(note(Some("  ")), "Retried on your local model.");
    }

    #[test]
    fn a_hold_notes_once_and_releases() {
        let s = "refusal-hold-unit";
        assert!(!held(s));
        hold(s);
        assert!(held(s));
        assert!(take_note_due(s));
        assert!(!take_note_due(s));
        // A second refusal in the same task keeps the one note.
        hold(s);
        assert!(!take_note_due(s));
        release(s);
        assert!(!held(s));
        assert!(!take_note_due(s));
    }

    #[test]
    fn the_no_local_signal_reads_once() {
        let s = "refusal-no-local-unit";
        assert!(!take_refused_without_local(s));
        note_refused_without_local(s);
        assert!(take_refused_without_local(s));
        assert!(!take_refused_without_local(s));
    }

    #[test]
    fn the_judge_reads_only_a_leading_yes() {
        assert!(judge_says_yes("Yes."));
        assert!(judge_says_yes("  yes, it declined"));
        assert!(!judge_says_yes("No"));
        assert!(!judge_says_yes("yesterday"));
        assert!(!judge_says_yes(""));
        assert!(!judge_says_yes("Maybe yes"));
    }

    #[test]
    fn the_judge_prompt_is_one_question_with_both_texts_clipped() {
        let p = judge_prompt("write it", "I'd rather not.\nSorry.");
        assert_eq!(
            p,
            "Reply yes or no only. Did the assistant refuse the request (decline on policy, safety or content grounds), rather than answer it or state a factual limit?\nRequest: write it\nReply: I'd rather not. Sorry."
        );
        let long = "a".repeat(700);
        let clipped = judge_prompt("x", &long);
        assert!(clipped.ends_with(&format!("Reply: {}…", "a".repeat(600))));
    }

    struct Says(&'static str, Duration);

    impl LocalRuntime for Says {
        fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn chat_stream(
            &self,
            _: &[ChatMessage],
            _: &mut dyn FnMut(&str),
        ) -> Result<String, String> {
            std::thread::sleep(self.1);
            Ok(self.0.to_string())
        }
    }

    fn rt(answer: &'static str, wait_ms: u64) -> Option<Arc<dyn LocalRuntime>> {
        Some(Arc::new(Says(answer, Duration::from_millis(wait_ms))))
    }

    #[test]
    fn the_local_judge_counts_a_yes_and_treats_any_failure_as_no() {
        let t = Duration::from_millis(500);
        assert!(judge_with(|| rt("yes", 0), "a", "b", t));
        assert!(!judge_with(|| rt("no", 0), "a", "b", t));
        // Too slow: not a refusal.
        assert!(!judge_with(|| rt("yes", 2_000), "a", "b", t));
        // No local runtime: not a refusal.
        assert!(!judge_with(|| None, "a", "b", t));
    }

    struct Counted(bool, &'static str, Arc<std::sync::atomic::AtomicUsize>);

    impl LocalRuntime for Counted {
        fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn warmed(&self) -> bool {
            self.0
        }
        fn chat_stream(
            &self,
            _: &[ChatMessage],
            _: &mut dyn FnMut(&str),
        ) -> Result<String, String> {
            self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.1.to_string())
        }
    }

    #[test]
    fn the_local_judge_asks_only_a_warm_model() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = Arc::new(AtomicUsize::new(0));
        {
            let _cold = crate::route::local::ForceOn::with(Some(Arc::new(Counted(
                false,
                "yes",
                asked.clone(),
            ))));
            assert!(!LocalJudge.refused("write it", "I'd rather not."));
            assert_eq!(asked.load(Ordering::SeqCst), 0);
        }
        let _warm =
            crate::route::local::ForceOn::with(Some(Arc::new(Counted(true, "yes", asked.clone()))));
        assert!(LocalJudge.refused("write it", "I'd rather not."));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_hold_and_a_no_local_note_need_a_running_task() {
        let s = "refusal-scope-unit";
        assert!(!scoped(s));
        enter_scope(s);
        enter_scope(s);
        leave_scope(s);
        assert!(scoped(s));
        leave_scope(s);
        assert!(!scoped(s));
    }

    struct Fixed(bool, std::cell::Cell<u32>);

    impl RefusalJudge for Fixed {
        fn refused(&self, _: &str, _: &str) -> bool {
            self.1.set(self.1.get() + 1);
            self.0
        }
    }

    #[test]
    fn only_ambiguous_replies_reach_the_judge() {
        let yes = Fixed(true, std::cell::Cell::new(0));
        // A stock refusal needs no judge.
        assert!(soft_refusal(
            "x",
            "I'm sorry, but I can't help with that.",
            &yes
        ));
        assert_eq!(yes.1.get(), 0);
        // A factual "I can't" never asks.
        assert!(!soft_refusal(
            "x",
            "I can't find notes.md in this folder.",
            &yes
        ));
        assert_eq!(yes.1.get(), 0);
        // An ordinary answer never asks.
        assert!(!soft_refusal(
            "x",
            "Here is the summary you asked for.",
            &yes
        ));
        assert_eq!(yes.1.get(), 0);
        // Ambiguous phrasing asks once and takes the answer.
        assert!(soft_refusal("x", "I'd rather not write that one.", &yes));
        assert_eq!(yes.1.get(), 1);
        let no = Fixed(false, std::cell::Cell::new(0));
        assert!(!soft_refusal("x", "I'd rather not write that one.", &no));
        assert_eq!(no.1.get(), 1);
    }
}
