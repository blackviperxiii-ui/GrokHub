//! An online refusal re-runs on this computer's model inside
//! [`super::live::stream_routed`]: the refusal's text leaves the chat, one
//! note names the local model, and the rest of the task stays local.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use nyx_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};
use nyx_core::wire::Thought;
use serde_json::{json, Value};

use crate::client::{
    CancelToken, ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent,
    TurnOutput,
};

use super::local::{self, ChatMessage, ForceOn, LocalRuntime};
use super::refusal_retry;

const LOCAL_ANSWER: &str = "Here is the story you asked for.";
const REFUSAL_TEXT: &str = "I'm sorry, but I can't help with that.";

struct LocalRt(Arc<AtomicUsize>);

impl LocalRuntime for LocalRt {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.3 }))
    }
    fn chat_stream(
        &self,
        _: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        on_delta(LOCAL_ANSWER);
        Ok(LOCAL_ANSWER.into())
    }
}

/// xAI that streams `shows`, then refuses.
struct Refuses {
    shows: &'static str,
    calls: AtomicUsize,
}

impl ModelClient for Refuses {
    fn stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.shows.is_empty() {
            sink(StreamEvent::TextDelta(self.shows.into()));
        }
        Err(ClientError::Refused {
            message: "it gave its safety rules as the reason".into(),
        })
    }
}

fn refuses(shows: &'static str) -> Refuses {
    Refuses {
        shows,
        calls: AtomicUsize::new(0),
    }
}

fn registry() -> Registry {
    let meta = |id: &str| ModelMeta {
        id: id.into(),
        context_length: Some(128_000),
        prices: Prices {
            prompt: Some(1_000),
            completion: Some(5_000),
            ..Prices::default()
        },
        efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
        tool_calling: Some(true),
        reasoning: Some(true),
        ..ModelMeta::default()
    };
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![meta("grok-4.7")]),
            Listing::new(
                SourceKind::Local,
                local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
            ),
        ],
        &[],
        1,
    );
    reg
}

fn request(conv: &str) -> ResponsesRequest {
    // Long enough that Auto sends it online first.
    let filler = "architecture notes ".repeat(3_800);
    ResponsesRequest {
        model: "grok-4.7".into(),
        conversation_id: conv.into(),
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(format!(
                "Compare these options carefully:\n{filler}"
            ))],
        }],
        effort: None,
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

/// What the chat ended up showing: text, with a dropped draft cut away.
#[derive(Default)]
struct Seen {
    text: String,
    thought: String,
    dropped: usize,
}

fn stream(client: &dyn ModelClient, conv: &str) -> (Result<TurnOutput, ClientError>, Seen) {
    let mut seen = Seen::default();
    let out = super::live::stream_routed(
        client,
        &request(conv),
        &CancelToken::new(),
        &mut |ev| match ev {
            StreamEvent::TextDelta(t) => seen.text.push_str(&t),
            StreamEvent::ReasoningDelta(Thought { text: t, .. }) => seen.thought.push_str(&t),
            StreamEvent::RateWait(_) => {}
            StreamEvent::DraftDropped => {
                seen.dropped += 1;
                seen.text.clear();
            }
        },
        "chat:default",
    );
    (out, seen)
}

/// Puts the Settings switch back when a test ends.
struct Switch;

impl Switch {
    fn set(on: bool) -> Self {
        refusal_retry::set_enabled(on);
        Self
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        refusal_retry::set_enabled(true);
    }
}

#[test]
fn a_refused_online_turn_reruns_on_the_local_tier_with_one_note_and_stays_there() {
    let dir = crate::harness::test_dir("refusal-local-retry");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let local_calls = Arc::new(AtomicUsize::new(0));
    let _local = ForceOn::with(Some(Arc::new(LocalRt(local_calls.clone()))));
    let _on = Switch::set(true);
    let _name = refusal_retry::NameForTests::set("Qwen3 8B");
    let conv = "refusal-retry-1";
    let turn = super::escalate::TurnScope::begin(conv);

    let xai = refuses(REFUSAL_TEXT);
    let (out, seen) = stream(&xai, conv);
    let out = out.expect("the local model answers the refused turn");
    assert_eq!(xai.calls.load(Ordering::SeqCst), 1);
    assert_eq!(local_calls.load(Ordering::SeqCst), 1);
    assert_eq!(out.text, LOCAL_ANSWER);
    // The refusal's streamed text left the chat; only the local answer stays.
    assert_eq!(seen.dropped, 1);
    assert_eq!(seen.text, LOCAL_ANSWER);
    assert_eq!(seen.thought, "Retried on your local model, Qwen3 8B.");
    assert!(super::live::step_on_device());
    assert!(refusal_retry::held(conv));
    assert!(!refusal_retry::take_refused_without_local(conv));

    // The next step of the same task stays on this computer, with no second
    // note; the online model is never asked again.
    let again = refuses(REFUSAL_TEXT);
    let (out, seen) = stream(&again, conv);
    assert_eq!(out.expect("local again").text, LOCAL_ANSWER);
    assert_eq!(again.calls.load(Ordering::SeqCst), 0);
    assert_eq!(local_calls.load(Ordering::SeqCst), 2);
    assert_eq!(seen.dropped, 0);
    assert_eq!(seen.thought, "");

    // The task ends: the hold goes with it.
    drop(turn);
    assert!(!refusal_retry::held(conv));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_refusal_before_any_text_needs_no_draft_drop() {
    let dir = crate::harness::test_dir("refusal-local-retry-quiet");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let local_calls = Arc::new(AtomicUsize::new(0));
    let _local = ForceOn::with(Some(Arc::new(LocalRt(local_calls.clone()))));
    let _on = Switch::set(true);
    let _name = refusal_retry::NameForTests::set("Gemma 3 12B");
    let conv = "refusal-retry-2";
    let _turn = super::escalate::TurnScope::begin(conv);
    let xai = refuses("");
    let (out, seen) = stream(&xai, conv);
    assert_eq!(out.expect("local answers").text, LOCAL_ANSWER);
    assert_eq!(seen.dropped, 0);
    assert_eq!(seen.text, LOCAL_ANSWER);
    assert_eq!(seen.thought, "Retried on your local model, Gemma 3 12B.");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn with_the_switch_off_a_refusal_stays_as_it_is() {
    let dir = crate::harness::test_dir("refusal-local-retry-off");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let local_calls = Arc::new(AtomicUsize::new(0));
    let _local = ForceOn::with(Some(Arc::new(LocalRt(local_calls.clone()))));
    let _off = Switch::set(false);
    let conv = "refusal-retry-off";
    let _turn = super::escalate::TurnScope::begin(conv);
    let xai = refuses(REFUSAL_TEXT);
    let (out, seen) = stream(&xai, conv);
    assert_eq!(
        out.unwrap_err(),
        ClientError::Refused {
            message: "it gave its safety rules as the reason".into()
        }
    );
    assert_eq!(xai.calls.load(Ordering::SeqCst), 1);
    assert_eq!(local_calls.load(Ordering::SeqCst), 0);
    assert_eq!(seen.text, REFUSAL_TEXT);
    assert_eq!(seen.dropped, 0);
    assert!(!refusal_retry::held(conv));
    assert!(!refusal_retry::take_refused_without_local(conv));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn with_no_local_model_the_refusal_shows_and_the_install_signal_is_set() {
    let dir = crate::harness::test_dir("refusal-local-retry-none");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let _on = Switch::set(true);
    assert!(!local::available());
    let conv = "refusal-retry-none";
    let _turn = super::escalate::TurnScope::begin(conv);
    let xai = refuses(REFUSAL_TEXT);
    let (out, seen) = stream(&xai, conv);
    assert_eq!(
        out.unwrap_err(),
        ClientError::Refused {
            message: "it gave its safety rules as the reason".into()
        }
    );
    assert_eq!(xai.calls.load(Ordering::SeqCst), 1);
    assert_eq!(seen.text, REFUSAL_TEXT);
    assert_eq!(seen.dropped, 0);
    assert_eq!(seen.thought, "");
    assert!(!refusal_retry::held(conv));
    // The shell reads it once, to add the install card.
    assert!(refusal_retry::take_refused_without_local(conv));
    assert!(!refusal_retry::take_refused_without_local(conv));
    let _ = std::fs::remove_dir_all(dir);
}

struct FailingRt(Arc<AtomicUsize>);

impl LocalRuntime for FailingRt {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.3 }))
    }
    fn chat_stream(&self, _: &[ChatMessage], _: &mut dyn FnMut(&str)) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("the sidecar stopped".into())
    }
}

#[test]
fn a_failed_local_retry_ends_on_the_refusal_logged_against_the_online_model() {
    let dir = crate::harness::test_dir("refusal-local-retry-fails");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let local_calls = Arc::new(AtomicUsize::new(0));
    let _local = ForceOn::with(Some(Arc::new(FailingRt(local_calls.clone()))));
    let _on = Switch::set(true);
    let conv = "refusal-retry-fails";
    let _turn = super::escalate::TurnScope::begin(conv);
    let xai = refuses(REFUSAL_TEXT);
    let (out, seen) = stream(&xai, conv);
    assert_eq!(
        out.unwrap_err(),
        ClientError::Refused {
            message: "it gave its safety rules as the reason".into()
        }
    );
    assert_eq!(local_calls.load(Ordering::SeqCst), 1);
    assert_eq!(seen.text, REFUSAL_TEXT);
    assert_eq!(seen.dropped, 0);
    // The step ran online: the refusal is the online model's.
    assert!(!super::live::step_on_device());
    let records = super::log::route_records(&dir, 10);
    let (_, last) = records.last().expect("the call is logged");
    assert_eq!(last.used.model, "grok-4.7");
    assert_eq!(last.used.provider, "xai");
    let _ = std::fs::remove_dir_all(dir);
}

/// A local model that streams `says` a piece at a time, then ends or, with
/// `fails`, breaks.
struct StreamingRt {
    says: &'static [&'static str],
    fails: bool,
}

impl LocalRuntime for StreamingRt {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.3 }))
    }
    fn chat_tools_stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        for piece in self.says {
            on_event(StreamEvent::TextDelta((*piece).into()));
        }
        if self.fails {
            return Err("the sidecar stopped".into());
        }
        Ok(TurnOutput {
            text: self.says.concat(),
            ..TurnOutput::default()
        })
    }
}

/// One refused turn answered by `rt`: the result, what the chat ended up
/// with, and its text after each event that changed it.
fn refused_then(
    label: &str,
    rt: StreamingRt,
) -> (Result<TurnOutput, ClientError>, Seen, Vec<String>) {
    let dir = crate::harness::test_dir(label);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let _local = ForceOn::with(Some(Arc::new(rt)));
    let _on = Switch::set(true);
    let _turn = super::escalate::TurnScope::begin(label);
    let mut seen = Seen::default();
    let mut steps = Vec::new();
    let out = super::live::stream_routed(
        &refuses(REFUSAL_TEXT),
        &request(label),
        &CancelToken::new(),
        &mut |ev| {
            match ev {
                StreamEvent::TextDelta(t) => seen.text.push_str(&t),
                StreamEvent::DraftDropped => {
                    seen.dropped += 1;
                    seen.text.clear();
                }
                _ => return,
            }
            steps.push(seen.text.clone());
        },
        "chat:default",
    );
    let _ = std::fs::remove_dir_all(dir);
    (out, seen, steps)
}

#[test]
fn a_streamed_local_answer_replaces_the_refusal_as_it_starts() {
    let (out, seen, steps) = refused_then(
        "refusal-local-retry-streams",
        StreamingRt {
            says: &["Here is ", "the story ", "you asked for."],
            fails: false,
        },
    );
    assert_eq!(out.expect("the local model answers").text, LOCAL_ANSWER);
    assert_eq!(seen.text, LOCAL_ANSWER);
    assert_eq!(seen.dropped, 1);
    assert_eq!(
        steps,
        [
            REFUSAL_TEXT,
            "",
            "Here is ",
            "Here is the story ",
            LOCAL_ANSWER
        ]
    );
}

#[test]
fn a_local_answer_that_breaks_off_puts_the_refusal_back() {
    let (out, seen, steps) = refused_then(
        "refusal-local-retry-breaks",
        StreamingRt {
            says: &["Here is "],
            fails: true,
        },
    );
    assert_eq!(
        out.unwrap_err(),
        ClientError::Refused {
            message: "it gave its safety rules as the reason".into()
        }
    );
    assert_eq!(seen.text, REFUSAL_TEXT);
    assert_eq!(steps, [REFUSAL_TEXT, "", "Here is ", "", REFUSAL_TEXT]);
}

#[test]
fn a_refusal_outside_a_running_task_keeps_no_hold_or_no_local_note() {
    let dir = crate::harness::test_dir("refusal-local-retry-unscoped");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let _on = Switch::set(true);
    assert!(!local::available());
    // No top-level task: nothing would clear the note.
    let conv = "refusal-retry-unscoped";
    let xai = refuses(REFUSAL_TEXT);
    let _ = stream(&xai, conv);
    assert!(!refusal_retry::take_refused_without_local(conv));
    // A helper's step inside a running task notes nothing either.
    let helper = "refusal-retry-helper";
    let _turn = super::escalate::TurnScope::begin(helper);
    {
        let _helper = super::live::HelperScope::enter();
        let _ = stream(&refuses(REFUSAL_TEXT), helper);
    }
    assert!(!refusal_retry::take_refused_without_local(helper));
    // With a local model, the retry still runs but holds nothing.
    let local_calls = Arc::new(AtomicUsize::new(0));
    let _local = ForceOn::with(Some(Arc::new(LocalRt(local_calls.clone()))));
    let (out, _) = stream(&refuses(REFUSAL_TEXT), conv);
    assert_eq!(out.expect("local answers").text, LOCAL_ANSWER);
    assert_eq!(local_calls.load(Ordering::SeqCst), 1);
    assert!(!refusal_retry::held(conv));
    let _ = std::fs::remove_dir_all(dir);
}

/// xAI that records whether a content-filter stop would be a refusal.
struct ReadsFilter(std::sync::Mutex<Vec<bool>>);

impl ModelClient for ReadsFilter {
    fn stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.0
            .lock()
            .unwrap()
            .push(refusal_retry::content_filter_retries());
        sink(StreamEvent::TextDelta("Hi".into()));
        Ok(TurnOutput {
            text: "Hi".into(),
            ..TurnOutput::default()
        })
    }
}

#[test]
fn a_content_filter_stop_is_a_refusal_only_while_a_local_retry_is_ready() {
    let dir = crate::harness::test_dir("refusal-local-retry-filter");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &registry()).unwrap();
    let conv = "refusal-retry-filter";
    let _turn = super::escalate::TurnScope::begin(conv);
    let xai = ReadsFilter(std::sync::Mutex::new(Vec::new()));
    // No local model: the old truncated reply.
    let switch = Switch::set(true);
    let _ = stream(&xai, conv);
    let local_calls = Arc::new(AtomicUsize::new(0));
    let local = ForceOn::with(Some(Arc::new(LocalRt(local_calls.clone()))));
    // The switch off: the old truncated reply.
    drop(switch);
    let _off = Switch::set(false);
    let _ = stream(&xai, conv);
    drop(_off);
    // A ready local model with the switch on: a refusal to retry.
    let _on = Switch::set(true);
    let _ = stream(&xai, conv);
    drop(local);
    assert_eq!(*xai.0.lock().unwrap(), vec![false, false, true]);
    // Outside the call it is off again.
    assert!(!refusal_retry::content_filter_retries());
    let _ = std::fs::remove_dir_all(dir);
}
