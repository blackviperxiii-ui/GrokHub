//! A result the lead already has reaches it once in a project chat.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::perm::ConfigGuard;
use crate::work::test_support::{git_repo, scratch};
use crate::{
    AuthKind, CancelToken, Engine, EngineParts, FunctionCall, Gate, HaltCheck, InputItem,
    ModelClient, NativeEngine, NoCards, PermMode, ResponsesRequest, SteerQueue, StreamEvent,
    TurnOutput,
};

const ASK: &str = "Use a helper to look into the build";
const READ: &str = "get_command_or_subagent_output";
const MARKER: &str = "HELPER-MARKER-7731";

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

type Step = (&'static str, Value);

#[derive(Default)]
struct Script {
    lead: VecDeque<Step>,
    helper: VecDeque<Step>,
    /// Before its last reply the lead waits for a queued notice.
    await_notice: bool,
    lead_saw: String,
    calls: u32,
}

struct Fake {
    id: String,
    project: PathBuf,
    script: Mutex<Script>,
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
        let lead = req.conversation_id == self.id;
        let step = if lead {
            script.lead_saw = req
                .input
                .iter()
                .map(|item| match item {
                    InputItem::FunctionCallOutput { output, .. } => output.clone(),
                    other => crate::compact::message_text(other).to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n---\n");
            script.lead.pop_front()
        } else {
            script.helper.pop_front()
        };
        if let Some((name, args)) = step {
            if name == READ {
                std::fs::write(self.project.join("go"), "").unwrap();
            }
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: format!("call_{}", script.calls),
                    name: name.into(),
                    arguments: args.to_string(),
                }],
                ..Default::default()
            });
        }
        if !lead {
            return Ok(say(&format!("Found {MARKER} in the build."), sink));
        }
        if std::mem::take(&mut script.await_notice)
            && !script.lead_saw.contains("<background-notice>")
        {
            let hub = crate::tasks::hub_for(&self.id);
            let until = Instant::now() + Duration::from_secs(20);
            while !hub.has_notices() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(say("That covers it.", sink))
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
    fn new(tag: &str, lead: Vec<Step>, helper: Vec<Step>) -> Self {
        let base = scratch(tag);
        let config = ConfigGuard::set(base.join("cfg"));
        let project = base.join("my-app");
        std::fs::create_dir_all(&project).unwrap();
        git_repo(&project);
        let id = format!("delivery-{tag}-{}", std::process::id());
        crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
        crate::code_guard::set_project_chat(&id, true);
        let fake = Arc::new(Fake {
            id: id.clone(),
            project: project.clone(),
            script: Mutex::new(Script {
                lead: lead.into(),
                helper: helper.into(),
                ..Default::default()
            }),
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: fake.clone(),
            workspace: project,
            model: "grok-4.7".into(),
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

    fn turn(&mut self, ask: &str) -> String {
        self.engine.prompt(ask, None, &mut |_| {}).unwrap();
        self.fake.script.lock().unwrap().lead_saw.clone()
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

fn background(marker: &str) -> Step {
    (
        "run_terminal_command",
        json!({"command": format!("echo {marker}"), "is_background": true}),
    )
}

/// A background command that ends only once the lead asks for its output,
/// so its notice can't arrive before that read.
fn held(marker: &str) -> Step {
    let wait = if cfg!(windows) {
        "while (-not (Test-Path go)) { Start-Sleep -Milliseconds 20 }"
    } else {
        "until [ -e go ]; do sleep 0.02; done"
    };
    (
        "run_terminal_command",
        json!({"command": format!("{wait}; echo {marker}"), "is_background": true}),
    )
}

#[test]
fn a_foreground_helpers_result_arrives_once() {
    let spawn = (
        "spawn_subagent",
        json!({"type": "explore", "prompt": "Look into the build"}),
    );
    let mut chat = Chat::new("fg", vec![spawn], vec![]);
    let saw = chat.turn(ASK);
    assert_eq!(saw.matches(MARKER).count(), 1, "{saw}");
    assert!(!saw.contains("<background-notice>"), "{saw}");
}

#[test]
fn a_background_helper_nobody_read_still_sends_its_notice() {
    let spawn = (
        "spawn_subagent",
        json!({"type": "explore", "prompt": "Look into the build", "background": true}),
    );
    let mut chat = Chat::new("bg", vec![spawn], vec![]);
    chat.fake.script.lock().unwrap().await_notice = true;
    chat.turn(ASK);
    let saw = chat.turn("thanks");
    assert!(saw.contains("Subagent s1 finished."), "{saw}");
    assert_eq!(saw.matches(MARKER).count(), 1, "{saw}");
}

#[test]
fn a_fully_read_background_command_is_not_repeated() {
    let read = (READ, json!({"task_id": "t1", "timeout_ms": 20000}));
    let mut chat = Chat::new("cmd", vec![held("CMD-MARKER-4410"), read], vec![]);
    let saw = chat.turn(ASK);
    assert!(saw.contains("status: exited\nexit_code: 0"), "{saw}");
    assert_eq!(saw.matches("CMD-MARKER-4410").count(), 1, "{saw}");
    assert!(!saw.contains("<background-notice>"), "{saw}");
}

#[test]
fn fully_read_background_commands_read_together_are_not_repeated() {
    let read = (READ, json!({"task_id": "t1,t2", "timeout_ms": 20000}));
    let steps = vec![held("CMD-MARKER-5521"), held("CMD-MARKER-6632"), read];
    let mut chat = Chat::new("cmds", steps, vec![]);
    let saw = chat.turn(ASK);
    assert_eq!(saw.matches("CMD-MARKER-5521").count(), 1, "{saw}");
    assert_eq!(saw.matches("CMD-MARKER-6632").count(), 1, "{saw}");
}

#[test]
fn an_unread_background_command_still_sends_its_notice() {
    let mut chat = Chat::new("unread", vec![background("CMD-MARKER-8854")], vec![]);
    chat.fake.script.lock().unwrap().await_notice = true;
    chat.turn(ASK);
    let saw = chat.turn("thanks");
    assert!(
        saw.contains("Background task t1 finished with exit 0."),
        "{saw}"
    );
    assert_eq!(saw.matches("CMD-MARKER-8854").count(), 1, "{saw}");
}

#[test]
fn a_worktree_result_says_the_merge_runs_directly() {
    let spawn = (
        "spawn_subagent",
        json!({"type": "general", "prompt": "Add notes.txt", "isolation": "worktree"}),
    );
    let write = ("write", json!({"path": "notes.txt", "content": "hello\n"}));
    let mut chat = Chat::new("wt", vec![spawn], vec![write]);
    let saw = chat.turn(ASK);
    assert!(saw.contains("ready to merge: 1 file"), "{saw}");
    assert!(
        saw.contains("to merge it directly, behind a restore point the person can undo."),
        "{saw}"
    );
    assert!(!saw.contains("will be asked"), "{saw}");
    assert_eq!(saw.matches(MARKER).count(), 1, "{saw}");
}
