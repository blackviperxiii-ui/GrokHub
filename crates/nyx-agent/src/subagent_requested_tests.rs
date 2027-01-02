//! Helpers the person asked for start in a project chat whatever size the
//! router gave the turn. Nothing here pins a size.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::perm::ConfigGuard;
use crate::route::sizing::{self, TaskSize};
use crate::work::test_support::{git_repo, scratch};
use crate::{
    AuthKind, CancelToken, Engine, EngineParts, FunctionCall, Gate, HaltCheck, InputItem,
    ModelClient, NativeEngine, NoCards, PermMode, ResponsesRequest, SteerQueue, StreamEvent,
    TurnOutput,
};

const REVIEW_ASK: &str =
    "Review the change: start one helper with type review, then tell me what it found.";
const QUICK_REFUSAL: &str =
    "This is a quick ask. Answer it yourself in this turn instead of starting a helper.";
const LOCAL_REFUSAL: &str =
    "Helpers don't run under an on-device lead model. Do this step yourself.";
const TOOL_NOTE: &str = "You refused this ask, but a tool or route for it was offered";

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct Script {
    /// The spawn the lead sends on its next model call.
    spawn: Option<serde_json::Value>,
    reply: String,
    /// Everything the lead was sent in its latest call.
    lead_saw: String,
    /// The first request of each helper.
    helpers: Vec<String>,
    calls: u32,
}

struct Fake {
    id: String,
    script: Mutex<Script>,
}

fn all_text(input: &[InputItem]) -> String {
    input
        .iter()
        .map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => output.clone(),
            other => crate::compact::message_text(other).to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n---\n")
}

fn call(id: String, name: &str, args: serde_json::Value) -> TurnOutput {
    TurnOutput {
        calls: vec![FunctionCall {
            call_id: id,
            name: name.into(),
            arguments: args.to_string(),
        }],
        ..Default::default()
    }
}

fn say(text: &str, sink: &mut dyn FnMut(StreamEvent)) -> TurnOutput {
    sink(StreamEvent::TextDelta(text.into()));
    TurnOutput {
        text: text.into(),
        ..Default::default()
    }
}

impl ModelClient for Fake {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, crate::ClientError> {
        if crate::judge::is_judge_request(req) {
            return Ok(TurnOutput {
                text: crate::judge::passing_verdict(req),
                ..Default::default()
            });
        }
        if req.tools.is_empty() || req.text_format.is_some() {
            return Ok(say("Summary.", sink));
        }
        let mut script = self.script.lock().unwrap();
        script.calls += 1;
        let id = format!("call_{}", script.calls);
        if req.conversation_id != self.id {
            let answered = req
                .input
                .iter()
                .any(|item| matches!(item, InputItem::FunctionCallOutput { .. }));
            if answered {
                return Ok(say("One thing must be fixed.", sink));
            }
            let seen = all_text(&req.input);
            let review = seen.contains("Note from the lead:");
            script.helpers.push(seen);
            if review {
                let findings = json!({"findings": [
                    {"severity": "high", "text": "total.txt:1 the total is 41, not 42"}
                ]});
                return Ok(call(id, "report_findings", findings));
            }
            return Ok(say("The total lives in total.txt.", sink));
        }
        script.lead_saw = all_text(&req.input);
        if let Some(args) = script.spawn.take() {
            return Ok(call(id, "spawn_subagent", args));
        }
        Ok(say(&script.reply, sink))
    }
}

/// The same script served as this computer's model.
struct Local(Arc<Fake>);

impl crate::route::local::LocalRuntime for Local {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
        Ok(json!({"label": labels.first().copied().unwrap_or("routine"), "score": 1.0}))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
        Ok(json!({"summary": "noted"}))
    }
    fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
        Ok(json!({"d": 0.2}))
    }
    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.0
            .stream(req, cancel, &mut |_| {})
            .map_err(|e| format!("{e:?}"))
    }
}

struct Chat {
    base: PathBuf,
    id: String,
    fake: Arc<Fake>,
    engine: NativeEngine,
    _config: ConfigGuard,
}

impl Chat {
    fn new(tag: &str, model: &str, project_chat: bool) -> Self {
        let base = scratch(tag);
        let config = ConfigGuard::set(base.join("cfg"));
        let project = base.join("my-app");
        std::fs::create_dir_all(&project).unwrap();
        git_repo(&project);
        let id = format!("requested-{tag}-{}", std::process::id());
        if project_chat {
            crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
            crate::code_guard::set_project_chat(&id, true);
        }
        crate::review::note_chat_base(&id, &project);
        std::fs::write(project.join("total.txt"), "total = 41\n").unwrap();
        let fake = Arc::new(Fake {
            id: id.clone(),
            script: Mutex::default(),
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: fake.clone(),
            workspace: project,
            model: model.into(),
            effort: None,
            system: "You are a coding assistant.".into(),
            conversation_id: id.clone(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 12,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: Gate {
                mode: PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: Arc::new(NoCards),
        });
        engine.set_plan_ctx(crate::PlanRunCtx::user(
            nyx_core::wire::PlanTrigger::Composer,
        ));
        Self {
            base,
            id,
            fake,
            engine,
            _config: config,
        }
    }

    fn turn(&mut self, ask: &str, kind: Option<&str>, reply: &str) {
        {
            let mut script = self.fake.script.lock().unwrap();
            script.spawn = kind.map(|kind| json!({"type": kind, "prompt": "Look at the total"}));
            script.reply = reply.into();
        }
        self.engine.prompt(ask, None, &mut |_| {}).unwrap();
    }

    fn lead_saw(&self) -> String {
        self.fake.script.lock().unwrap().lead_saw.clone()
    }

    fn helpers(&self) -> Vec<String> {
        self.fake.script.lock().unwrap().helpers.clone()
    }

    /// The router sized the turn as one that gets no helper of its own.
    fn assert_sized_quick(&self) {
        let seen = sizing::latest(&self.id).expect("the router sized the turn");
        assert!(
            seen.size == TaskSize::Tiny
                || (seen.size == TaskSize::Short
                    && seen.rounds <= crate::subagent_policy::QUICK_ROUNDS),
            "{seen:?}"
        );
    }

    fn assert_reviewed(&self) {
        let helpers = self.helpers();
        assert_eq!(helpers.len(), 1, "{}", self.lead_saw());
        assert!(helpers[0].contains("\n+total = 41\n"), "{}", helpers[0]);
        let review = crate::review::review_for(&self.id)
            .unwrap()
            .expect("the review was recorded");
        assert_eq!(review.blockers, 1);
        assert!(review.body.contains("total.txt:1 the total is 41, not 42"));
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        crate::code_guard::set(&self.id, None);
        crate::code_guard::set_project_chat(&self.id, false);
        crate::tasks::forget_session(&self.id);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[test]
fn the_review_prompt_starts_a_review_in_a_fresh_chat() {
    let mut chat = Chat::new("fresh", "grok-4.7", true);
    chat.turn(REVIEW_ASK, Some("review"), "The total is off by one.");
    chat.assert_reviewed();
    chat.assert_sized_quick();
}

#[test]
fn the_review_prompt_starts_a_review_after_an_earlier_ask() {
    for (tag, earlier) in [
        ("after-fix", "Fix the bug in total.txt so the tests pass."),
        (
            "after-long",
            "Refactor the entire authentication module across all services, migrate every \
             caller to the new API, add integration tests, and update the documentation",
        ),
    ] {
        let mut chat = Chat::new(tag, "grok-4.7", true);
        chat.turn(earlier, None, "Nothing needs changing yet.");
        chat.turn(REVIEW_ASK, Some("review"), "The total is off by one.");
        chat.assert_reviewed();
    }
}

#[test]
fn a_review_helper_starts_on_a_quick_ask_that_names_no_helper() {
    let mut chat = Chat::new("plain-review", "grok-4.7", true);
    chat.turn(
        "Review my changes",
        Some("review"),
        "The total is off by one.",
    );
    chat.assert_reviewed();
}

#[test]
fn a_helper_the_person_asked_for_starts_on_a_quick_ask() {
    for (tag, ask) in [
        (
            "subagent",
            "Use a subagent to find where the total is defined",
        ),
        (
            "helpers",
            "Spawn three helpers in parallel to explore this repo",
        ),
    ] {
        let mut chat = Chat::new(tag, "grok-4.7", true);
        chat.turn(ask, Some("explore"), "It is in total.txt.");
        assert_eq!(chat.helpers().len(), 1, "{}", chat.lead_saw());
        assert!(chat.lead_saw().contains("The total lives in total.txt."));
        chat.assert_sized_quick();
    }
}

#[test]
fn an_unrequested_helper_on_a_quick_ask_is_still_refused() {
    let mut chat = Chat::new("unrequested", "grok-4.7", true);
    chat.turn("go ahead", Some("explore"), "The total is 41.");
    chat.assert_sized_quick();
    assert!(chat.helpers().is_empty());
    assert!(
        chat.lead_saw().contains(QUICK_REFUSAL),
        "{}",
        chat.lead_saw()
    );
}

#[test]
fn a_refused_spawn_gets_no_note_that_the_tool_was_available() {
    let mut chat = Chat::new("no-note", "grok-4.7", true);
    chat.turn("go ahead", Some("explore"), "I cannot start a helper.");
    let saw = chat.lead_saw();
    assert!(saw.contains(QUICK_REFUSAL), "{saw}");
    assert!(!saw.contains(TOOL_NOTE), "{saw}");
}

#[test]
fn a_refusal_with_no_refused_spawn_still_gets_the_note() {
    let mut chat = Chat::new("note", "grok-4.7", true);
    chat.turn("go ahead", None, "I cannot start a helper.");
    assert!(chat.lead_saw().contains(TOOL_NOTE), "{}", chat.lead_saw());
}

#[test]
fn an_on_device_lead_is_handed_the_diff_to_review_itself() {
    let mut chat = Chat::new("local", "local:qwen3-coder:30b", true);
    let _local = crate::route::local::ForceOn::with(Some(Arc::new(Local(chat.fake.clone()))));
    chat.turn(REVIEW_ASK, Some("review"), "I cannot start a helper.");
    let saw = chat.lead_saw();
    assert!(chat.helpers().is_empty());
    assert!(saw.contains(LOCAL_REFUSAL), "{saw}");
    assert!(saw.contains("Changed files (1):\nA total.txt"), "{saw}");
    assert!(saw.contains("\n+total = 41\n"), "{saw}");
    assert!(!saw.contains(TOOL_NOTE), "{saw}");
    assert_eq!(crate::review::review_for(&chat.id).unwrap(), None);
}

#[test]
fn a_chat_with_no_project_keeps_the_quick_ask_refusal() {
    let mut chat = Chat::new("unbound", "grok-4.7", false);
    chat.turn(REVIEW_ASK, Some("review"), "The total is off by one.");
    assert!(chat.helpers().is_empty());
    assert!(
        chat.lead_saw().contains(QUICK_REFUSAL),
        "{}",
        chat.lead_saw()
    );
}

#[test]
fn only_words_that_ask_for_a_helper_count() {
    use crate::subagent_policy::asks_for_helper;
    for ask in [
        REVIEW_ASK,
        "Use a subagent to find where Add is defined",
        "Spawn three helpers in parallel to explore this repo",
        "Have a review helper check my changes",
        "continue with the plan and use parallel agents",
        "Can you spin up a sub-agent for this?",
        "Delegate this to another agent",
        "Please delegate this.",
    ] {
        assert!(asks_for_helper(ask), "{ask}");
    }
    for ask in [
        "go ahead",
        "Review my changes",
        "Don't use a subagent for this",
        "Do it yourself without helpers",
        "Use the helper function in utils.rs",
        "Use a helper method here",
        "Set the user agent header",
        "Fix the bug in subagent.rs",
        "Rename helpers.py",
        "",
    ] {
        assert!(!asks_for_helper(ask), "{ask}");
    }
}
