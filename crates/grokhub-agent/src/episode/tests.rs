//! Spike-3b acceptance: a fake model (worker, judge and fold) and a fake
//! desktop backend drive the real kernel, gate and span store.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::client::{
    responses_body, ClientError, ContentPart, FunctionCall, InputItem, ModelClient,
    ResponsesRequest, StreamEvent, TurnOutput, Usage,
};
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::harness::{
    done_without_criteria, read_spans, ParkRequest, DONE_WITHOUT_CRITERIA, VERIFY_TOOL,
};
use crate::run::{HaltCheck, SteerQueue};
use crate::tools::{DesktopOps, ToolOutput};
use crate::CancelToken;

const CHAT: &str = "chat-ep";
const WORKER_THOUGHT: &str = "WORKER-SECRET-REASONING-7f3";
const TYPED: &str = "hunter2-typed-value-91";

/// What the worker does on its `n`th call (0-based).
#[derive(Clone)]
enum Act {
    Click(u32),
    /// The same "Save" click every time.
    ClickSave,
    HardClick,
    /// A click at the Delete button's point with no label of the model's own:
    /// only the driver's hint says what is there.
    BareClick,
    Type,
    /// Types this text.
    TypeText(&'static str),
    Zoom(&'static str),
    /// Reads this workspace file.
    Read(&'static str),
    /// Reads two workspace files, then clicks, in one batch.
    ReadsAndClick(&'static str, &'static str),
    Reads(usize),
    Done,
    /// Done, with a `VERIFY_OK` of its own: no detector finding on a reject.
    DoneSelfChecked,
    /// Done, self-checked, with a sum that doesn't add up.
    DoneWrongSum,
    Say,
    Shell(&'static str),
    /// Asks to merge a helper's work.
    Merge,
    Shot,
    /// Draws a panel with show_panel.
    Panel,
    /// A click in a length-truncated reply: must not execute.
    TruncatedClick,
}

type Script = Box<dyn Fn(usize) -> Act + Send + Sync>;

struct FakeModel {
    script: Script,
    worker_calls: Mutex<Vec<ResponsesRequest>>,
    judge_calls: Mutex<Vec<ResponsesRequest>>,
    fold_calls: Mutex<Vec<ResponsesRequest>>,
    judge_says: &'static str,
    /// The first this-many checker calls fail to run.
    judge_errors: usize,
    /// From this checker call (0-based) on, it says this instead.
    judge_later: Option<(usize, &'static str)>,
    clock: Arc<AtomicU64>,
    tick_ms: u64,
    steer: Option<(usize, SteerQueue)>,
    answer_at: Option<(usize, Arc<FakeParks>, bool)>,
    /// Stop pressed while this worker call is in flight.
    cancel_at: Option<(usize, CancelToken)>,
    /// Pause pressed while this worker call is in flight.
    pause_at: Option<(usize, Arc<AtomicBool>)>,
}

fn first_text(req: &ResponsesRequest, at: usize) -> String {
    match req.input.get(at) {
        Some(InputItem::Message { content, .. }) => match content.first() {
            Some(ContentPart::InputText(t)) => t.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn call(n: usize, name: &str, args: Value) -> FunctionCall {
    FunctionCall {
        call_id: format!("c{n}-{name}"),
        name: name.into(),
        arguments: args.to_string(),
    }
}

impl ModelClient for FakeModel {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let system = first_text(req, 0);
        let usage = Usage {
            input_tokens: 1_000,
            output_tokens: 20,
            reasoning_tokens: 5,
            cost_in_usd_ticks: 10,
            cached_tokens: 0,
        };
        if system == (*JUDGE_SYSTEM) {
            let n = {
                let mut calls = self.judge_calls.lock().unwrap();
                calls.push(req.clone());
                calls.len() - 1
            };
            if n < self.judge_errors {
                return Err(ClientError::Protocol("checker offline".into()));
            }
            let says = match self.judge_later {
                Some((from, later)) if n >= from => later,
                _ => self.judge_says,
            };
            return Ok(TurnOutput {
                text: says.into(),
                reasoning: String::new(),
                calls: vec![],
                usage,
                ..Default::default()
            });
        }
        if system == FOLD_SYSTEM {
            self.fold_calls.lock().unwrap().push(req.clone());
            let body = first_text(req, 1);
            let text: String = body.replace('\n', " ").chars().take(80).collect();
            return Ok(TurnOutput {
                text: format!("fold: {text}"),
                reasoning: String::new(),
                calls: vec![],
                usage,
                ..Default::default()
            });
        }
        let n = {
            let mut calls = self.worker_calls.lock().unwrap();
            calls.push(req.clone());
            calls.len() - 1
        };
        self.clock.fetch_add(self.tick_ms, Ordering::SeqCst);
        if let Some((at, q)) = &self.steer {
            if *at == n {
                q.push("now open the Wi-Fi page");
            }
        }
        if let Some((at, parks, approve)) = &self.answer_at {
            if *at == n {
                parks.answer_all(*approve);
            }
        }
        if let Some((at, pause)) = &self.pause_at {
            if *at == n {
                pause.store(true, Ordering::SeqCst);
            }
        }
        if let Some((at, token)) = &self.cancel_at {
            if *at == n {
                token.cancel();
                return Err(ClientError::Cancelled);
            }
        }
        // A cache that holds the prefix: everything but the last message.
        let cached = if n == 0 { 0 } else { 800 };
        let usage = Usage {
            cached_tokens: cached,
            ..usage
        };
        let act = (self.script)(n);
        let truncated = matches!(act, Act::TruncatedClick);
        let (text, calls) = match act {
            Act::Click(x) => (
                String::new(),
                vec![call(n, "click", json!({"x": x, "y": 40}))],
            ),
            Act::TruncatedClick => (
                String::new(),
                vec![call(n, "click", json!({"x": 7, "y": 40}))],
            ),
            Act::ClickSave => (
                String::new(),
                vec![call(
                    n,
                    "click",
                    json!({"x": 120, "y": 40, "label": "Save"}),
                )],
            ),
            Act::HardClick => (
                String::new(),
                vec![call(
                    n,
                    "click",
                    json!({"x": 900, "y": 40, "label": "Delete"}),
                )],
            ),
            Act::BareClick => (
                String::new(),
                vec![call(n, "click", json!({"x": 900, "y": 40}))],
            ),
            Act::Type => (String::new(), vec![call(n, "type", json!({"text": TYPED}))]),
            Act::TypeText(text) => (String::new(), vec![call(n, "type", json!({"text": text}))]),
            Act::Zoom(id) => (
                String::new(),
                vec![call(n, "zoom", json!({"span_ref": id, "n": 1}))],
            ),
            Act::Read(path) => (
                String::new(),
                vec![call(n, "read_file", json!({"target_file": path}))],
            ),
            Act::ReadsAndClick(a, b) => (
                String::new(),
                vec![
                    call(n, "read_file", json!({"target_file": a})),
                    call(n + 100, "read_file", json!({"target_file": b})),
                    call(n + 200, "click", json!({"x": 5, "y": 40})),
                ],
            ),
            Act::Reads(k) => (
                String::new(),
                (0..k)
                    .map(|i| {
                        call(
                            n * 100 + i,
                            "read_file",
                            json!({"path": format!("missing-{i}.txt")}),
                        )
                    })
                    .collect(),
            ),
            Act::Done => ("All set.\nGOAL_COMPLETE".into(), vec![]),
            Act::DoneSelfChecked => ("Saved it.\nVERIFY_OK\nGOAL_COMPLETE".into(), vec![]),
            Act::DoneWrongSum => (
                "Cleared 2 + 3 = 6 GB.\nVERIFY_OK\nGOAL_COMPLETE".into(),
                vec![],
            ),
            Act::Say => ("Which network should I pick?".into(), vec![]),
            Act::Shell(cmd) => (
                String::new(),
                vec![call(n, "run_terminal_command", json!({"command": cmd}))],
            ),
            Act::Merge => (
                String::new(),
                vec![call(
                    n,
                    "merge_subagent_work",
                    json!({"work": "mb3x9k2a-7q1z"}),
                )],
            ),
            Act::Shot => (String::new(), vec![call(n, "screenshot", json!({}))]),
            Act::Panel => (
                String::new(),
                vec![call(
                    n,
                    "show_panel",
                    json!({"title": "Wi-Fi — on ✓", "elements": [{"type": "text", "text": "Connected."}]}),
                )],
            ),
        };
        Ok(TurnOutput {
            text,
            reasoning: WORKER_THOUGHT.into(),
            reasoning_items: Vec::new(),
            calls,
            usage,
            truncated,
            truncate_reason: truncated.then(|| "max_output_tokens".into()),
            ..Default::default()
        })
    }
}

#[derive(Default)]
struct FakeDesk {
    calls: Mutex<Vec<(String, Value)>>,
    halt: Arc<AtomicBool>,
    /// Halt once this many clicks ran.
    halt_after_clicks: Option<usize>,
    calls_at_halt: Mutex<Option<usize>>,
    /// Every screenshot is the same frame: no step changes the screen.
    still: bool,
    /// A click on this label fails.
    fail_label: Option<&'static str>,
    /// Every screenshot fails with this.
    shot_error: Option<&'static str>,
    /// The driver reads a Halt (the stamp) that the turn's own halt check,
    /// started after it, does not.
    stamped: AtomicBool,
    /// The lock screen is up.
    lock: AtomicBool,
    /// Add what the real driver reads beside a call: the control under a
    /// click at the Delete button's point, and the focused window.
    hints: bool,
}

impl FakeDesk {
    fn count(&self, name: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .count()
    }

    fn total(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl DesktopOps for FakeDesk {
    fn halted(&self) -> bool {
        self.halt.load(Ordering::SeqCst) || self.stamped.load(Ordering::SeqCst)
    }

    fn locked(&self) -> bool {
        self.lock.load(Ordering::SeqCst)
    }

    fn hint(&self, name: &str, args: &Value) -> Value {
        let mut hinted = args.clone();
        if !self.hints {
            return hinted;
        }
        match name {
            "click" if args["x"] == json!(900) => {
                hinted["_target"] =
                    json!({"label": "Delete", "role": "push button", "window": "Mail"});
            }
            "click" => hinted["_target"] = json!({"unknown": true, "window": "Mail"}),
            "type" => hinted["window"] = json!("Terminal"),
            _ => {}
        }
        hinted
    }

    fn call(&self, name: &str, args: &Value) -> ToolOutput {
        let mut calls = self.calls.lock().unwrap();
        calls.push((name.into(), args.clone()));
        let n = calls.len();
        let clicks = calls.iter().filter(|(c, _)| c == "click").count();
        drop(calls);
        if name == "click" && Some(clicks) == self.halt_after_clicks {
            self.halt.store(true, Ordering::SeqCst);
            *self.calls_at_halt.lock().unwrap() = Some(n);
        }
        if name == "click"
            && self.fail_label.is_some()
            && args.get("label").and_then(Value::as_str) == self.fail_label
        {
            return ToolOutput::err("no such button");
        }
        if let (Some(err), "screenshot") = (self.shot_error, name) {
            return ToolOutput::err(err);
        }
        if name == "screenshot" {
            return ToolOutput {
                text: "windows: Settings, Terminal".into(),
                image_data_url: Some(if self.still {
                    "data:image/png;base64,FRAME".into()
                } else {
                    format!("data:image/png;base64,FRAME{n}")
                }),
                failed: false,
                mcp_app: None,
            };
        }
        ToolOutput::ok(format!("{name} ok"))
    }
}

struct Halt(Arc<AtomicBool>);

impl HaltCheck for Halt {
    fn halted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct FakeParks {
    posted: Mutex<Vec<ParkRequest>>,
    answers: Mutex<HashMap<String, bool>>,
    withdrawn: Mutex<Vec<String>>,
    /// How long ago every answer was given, when the test says.
    answered_ago: Mutex<Option<std::time::Duration>>,
}

impl FakeParks {
    fn answer_all(&self, approve: bool) {
        let ids: Vec<String> = self
            .posted
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.id.clone())
            .collect();
        let mut a = self.answers.lock().unwrap();
        for id in ids {
            a.insert(id, approve);
        }
    }
}

impl Parks for FakeParks {
    fn post(&self, req: &ParkRequest) -> bool {
        self.posted.lock().unwrap().push(req.clone());
        true
    }

    fn answer(&self, id: &str) -> Option<bool> {
        self.answers.lock().unwrap().remove(id)
    }

    fn answer_age(&self, _id: &str) -> Option<std::time::Duration> {
        *self.answered_ago.lock().unwrap()
    }

    fn withdraw(&self, id: &str) {
        self.withdrawn.lock().unwrap().push(id.into());
    }
}

impl Parks for Arc<FakeParks> {
    fn post(&self, req: &ParkRequest) -> bool {
        self.as_ref().post(req)
    }

    fn answer(&self, id: &str) -> Option<bool> {
        self.as_ref().answer(id)
    }

    fn answer_age(&self, id: &str) -> Option<std::time::Duration> {
        self.as_ref().answer_age(id)
    }

    fn withdraw(&self, id: &str) {
        self.as_ref().withdraw(id)
    }
}

struct Rig {
    dir: PathBuf,
    model: FakeModel,
    desk: FakeDesk,
    parks: Arc<FakeParks>,
    steer: SteerQueue,
    clock: Arc<AtomicU64>,
    cancel: CancelToken,
    perms: Option<crate::perm::Policy>,
    pause: Arc<AtomicBool>,
    mode: PermMode,
    /// The soft asks the kernel raised: the tool and the card's line.
    asks: Mutex<Vec<(String, String)>>,
    /// The panels the kernel handed the chat: call id and spec.
    panels: Mutex<Vec<(String, Value)>>,
}

const T0: u64 = 1_800_000_000_000;

fn rig(label: &str, script: Script) -> Rig {
    let clock = Arc::new(AtomicU64::new(T0));
    let dir = crate::harness::test_dir(&format!("episode-{label}"));
    let desk = FakeDesk::default();
    Rig {
        dir,
        model: FakeModel {
            script,
            worker_calls: Mutex::new(vec![]),
            judge_calls: Mutex::new(vec![]),
            fold_calls: Mutex::new(vec![]),
            judge_says: "VERIFY_OK",
            judge_errors: 0,
            judge_later: None,
            clock: Arc::clone(&clock),
            tick_ms: 1_000,
            steer: None,
            answer_at: None,
            cancel_at: None,
            pause_at: None,
        },
        desk,
        parks: Arc::new(FakeParks::default()),
        steer: SteerQueue::new(),
        clock,
        cancel: CancelToken::new(),
        perms: None,
        pause: Arc::new(AtomicBool::new(false)),
        mode: PermMode::Always,
        asks: Mutex::new(Vec::new()),
        panels: Mutex::new(Vec::new()),
    }
}

impl Rig {
    fn run(&self, ep: &mut Episode, view: &mut EpisodeView) -> EpisodeOut {
        let halt = Halt(Arc::clone(&self.desk.halt));
        let clock = Arc::clone(&self.clock);
        let now = move || clock.load(Ordering::SeqCst);
        let k = KernelIn {
            client: &self.model,
            provider: crate::route::PROVIDER_XAI,
            model: "grok-4.7",
            effort: None,
            system: "cabin rules",
            workspace: &self.dir,
            config_dir: &self.dir,
            gate: Gate {
                mode: self.mode,
                readonly_session: false,
                attended: true,
                desktop: true,
            },
            access: crate::harness::AccessMode::Supervised,
            desktop: &self.desk,
            parks: &self.parks,
            permits: &ClosedPermits,
            halt: &halt,
            cancel: &self.cancel,
            pause: &self.pause,
            steer: &self.steer,
            clock: &now,
            held: &[],
            perms: self.perms.as_ref(),
        };
        run_episode(&k, ep, view, &mut |ev| match ev {
            crate::run::LoopEvent::Permission { name, action, .. } => {
                self.asks.lock().unwrap().push((name, action));
            }
            crate::run::LoopEvent::Panel { id, spec } => {
                self.panels.lock().unwrap().push((id, spec));
            }
            _ => {}
        })
    }

    fn episode(&self, goal: &str) -> Episode {
        Episode::begin(&new_episode_id(T0), CHAT, goal, T0, &[])
    }

    fn spans(&self) -> Vec<crate::harness::Span> {
        read_spans(&self.dir, CHAT).unwrap()
    }
}

fn clicks_then_done(steps: usize) -> Script {
    Box::new(move |n| {
        if n < steps {
            Act::Click(n as u32)
        } else {
            Act::Done
        }
    })
}

#[test]
fn a_panel_drawn_in_an_episode_reaches_the_chat() {
    let r = rig(
        "panel",
        Box::new(|n| if n == 0 { Act::Panel } else { Act::Done }),
    );
    let config = r.dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("generative_ui.toml"), "enabled = true\n").unwrap();
    let _guard = crate::perm::ConfigGuard::set(&config);
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let mut view = EpisodeView::default();
    r.run(&mut ep, &mut view);
    let panels = r.panels.lock().unwrap().clone();
    assert_eq!(panels.len(), 1, "{panels:?}");
    assert_eq!(panels[0].1["title"], "Wi-Fi — on ✓");
    assert_eq!(panels[0].1["elements"][0]["text"], "Connected.");
}

fn is_step(s: &crate::harness::Span) -> bool {
    s.claim.starts_with("episode step")
}

#[test]
fn a_25_step_episode_is_one_trace_with_one_shape_per_step() {
    let r = rig("25", clicks_then_done(25));
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let mut view = EpisodeView::default();
    let out = r.run(&mut ep, &mut view);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let spans = r.spans();
    assert!(spans.len() > 25);
    assert!(
        spans.iter().all(|s| s.episode == ep.id),
        "every span carries the episode id"
    );
    let steps: Vec<_> = spans.iter().filter(|s| is_step(s)).collect();
    assert_eq!(steps.len(), 25);
    for s in &steps {
        assert_eq!(
            (s.tool.as_str(), s.decision.as_str(), s.path.as_str()),
            ("click", "allow", "E")
        );
        assert_eq!(s.goal_step, "Turn on Wi-Fi in Settings");
        assert_eq!(s.ui_changed, Some(true));
        assert_eq!(s.result, "click ok");
        let t = s.tokens.as_ref().expect("the step's model call is logged");
        assert_eq!(
            (t.class.as_str(), t.input, t.out, t.reasoning, t.cost_ticks),
            ("episode:step", 1_000, 20, 5, 10)
        );
    }
    assert_eq!(steps[0].tokens.as_ref().unwrap().cached, 0);
    assert_eq!(
        steps[1].tokens.as_ref().unwrap().cached,
        800,
        "cached tokens are logged per step"
    );
    let check = spans.iter().find(|s| s.tool == VERIFY_TOOL).unwrap();
    assert_eq!(
        (check.result.as_str(), check.claim.as_str()),
        ("pass", "VERIFY_OK")
    );
    assert_eq!(check.tokens.as_ref().unwrap().class, "background:judge");
    assert_eq!(check.tokens.as_ref().unwrap().effort, "low");
    let end = spans.last().unwrap();
    assert_eq!(
        (
            end.tool.as_str(),
            end.decision.as_str(),
            end.result.as_str()
        ),
        (EPISODE_TOOL, "end", "verified")
    );
    assert_eq!(end.claim, "Desktop session · 25 steps · 0 min");
    assert_eq!(r.desk.count("click"), 25);
    assert_eq!(ep.ended, Some(EpisodeEnd::Verified));
}

/// Step 8 is a hard Delete click (no backup can cover it); the other 19 clicks don't depend on it. Worker
/// calls are 30 s apart, so the card passes the 300 s TTL at call 18.
fn delete_parked_past_ttl(label: &str) -> Rig {
    let mut r = rig(
        label,
        Box::new(|n| match n {
            7 => Act::HardClick,
            n if n < 20 => Act::Click(n as u32),
            _ => Act::Done,
        }),
    );
    r.model.tick_ms = 30_000;
    r
}

fn deletes(r: &Rig) -> usize {
    r.desk
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, a)| a.get("label").is_some())
        .count()
}

#[test]
fn an_unanswered_hard_step_parks_only_itself_and_the_episode_waits_instead_of_ending() {
    let r = delete_parked_past_ttl("hard");
    let mut ep = r.episode("Reply to the thread");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(
        out.stop,
        EpisodeStop::Waiting,
        "a parked step keeps the episode open"
    );
    // The card names the control, not the span's redacted args.
    let action = "Loadout wants to click Delete in the focused window";
    assert_eq!(r.parks.posted.lock().unwrap()[0].action, action);
    assert_eq!(
        out.reply,
        format!("All set.\n\n{WAITING_ON_YOU}\u{201c}{action}\u{201d}. Approve its card and I'll run it once and go on.")
    );
    let spans = r.spans();
    let park = spans.iter().find(|s| s.decision == "park").unwrap();
    assert_eq!(
        (
            park.tool.as_str(),
            park.approval_class.as_str(),
            park.claim.as_str()
        ),
        ("click", "delete", "episode step 8")
    );
    let deny: Vec<_> = spans.iter().filter(|s| s.decision == "deny").collect();
    assert_eq!(
        deny.len(),
        1,
        "one span when the TTL passes, not one per step"
    );
    assert_eq!(
        deny[0].result,
        "hard-class delete unanswered after 300s — not run; waiting on your card"
    );
    assert_eq!(deny[0].episode, ep.id);
    // The Delete never ran; the 19 clicks that don't need it did.
    assert_eq!(r.desk.count("click"), 19);
    assert_eq!(deletes(&r), 0);
    assert!(
        !spans.iter().any(|s| s.tool == VERIFY_TOOL),
        "no check while a step is parked"
    );
    assert!(
        !spans.iter().any(|s| s.decision == "end"),
        "the episode did not end"
    );
    // The card stays up for a late answer; nothing withdrew it.
    assert!(r.parks.withdrawn.lock().unwrap().is_empty());
    assert_eq!((ep.parks.len(), ep.parks[0].waiting), (1, true));
    // From the TTL on, every worker call is told what waits and to go on without it.
    let line = format!("Waiting on the user: `{action}` (step 8) runs only after they approve its card. Do the other parts of the goal that don't depend on it; don't retry it.");
    let told: Vec<bool> = nows(&r.model).iter().map(|n| n.contains(&line)).collect();
    assert_eq!(told.iter().position(|t| *t), Some(18));
    assert!(told[18..].iter().all(|t| *t));
}

#[test]
fn a_late_approve_runs_the_parked_step_once_and_the_episode_finishes() {
    let r = delete_parked_past_ttl("late-approve");
    let mut ep = r.episode("Reply to the thread");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Waiting
    );
    r.parks.answer_all(true);
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(deletes(&r), 1);
    let ran: Vec<_> = r
        .spans()
        .into_iter()
        .filter(|s| s.decision == "approve")
        .collect();
    assert_eq!(ran.len(), 1);
    assert!(ran[0].hard_approved);
    assert_eq!(
        (ran[0].tool.as_str(), ran[0].goal_step.as_str()),
        ("click", "Reply to the thread")
    );
    assert!(ep.parks.is_empty());
    // A second answer or another turn never runs it again.
    r.parks.answer_all(true);
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    assert_eq!(deletes(&r), 1);
}

#[test]
fn a_late_deny_never_runs_the_parked_step() {
    let r = delete_parked_past_ttl("late-deny");
    let mut ep = r.episode("Reply to the thread");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Waiting
    );
    r.parks.answer_all(false);
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(
        out.stop,
        EpisodeStop::Ended(EpisodeEnd::Verified),
        "the rest of the goal finishes"
    );
    assert_eq!(deletes(&r), 0);
    let results: Vec<String> = r
        .spans()
        .into_iter()
        .filter(|s| s.decision == "deny")
        .map(|s| s.result)
        .collect();
    assert_eq!(
        results,
        vec![
            "hard-class delete unanswered after 300s — not run; waiting on your card".to_string(),
            "denied".to_string()
        ]
    );
    assert!(ep.parks.is_empty());
}

#[test]
fn halt_while_a_step_waits_past_its_ttl_denies_it() {
    let r = delete_parked_past_ttl("wait-halt");
    let mut ep = r.episode("Reply to the thread");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Waiting
    );
    r.desk.halt.store(true, Ordering::SeqCst);
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Halt)
    );
    let last_deny = r
        .spans()
        .into_iter()
        .rev()
        .find(|s| s.decision == "deny")
        .unwrap();
    assert_eq!(
        (last_deny.tool.as_str(), last_deny.result.as_str()),
        ("click", "halt — fail-closed Deny")
    );
    assert_eq!(
        *r.parks.withdrawn.lock().unwrap(),
        vec![format!("{PARK_PREFIX}{}-8", ep.id)]
    );
    // An approve that lands after the halt finds nothing to run.
    r.parks.answer_all(true);
    r.desk.halt.store(false, Ordering::SeqCst);
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Halt)
    );
    assert_eq!(deletes(&r), 0);
}

#[test]
fn halt_at_step_10_denies_every_park_and_the_desktop_gets_nothing_more() {
    let mut r = rig(
        "halt",
        Box::new(|n| match n {
            2 | 6 => Act::HardClick,
            n => Act::Click(n as u32),
        }),
    );
    // Steps 1-10 with 3 and 7 parked: the 8th click is step 10.
    r.desk.halt_after_clicks = Some(8);
    let mut ep = r.episode("Clean up the downloads");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Halt));
    assert_eq!(ep.steps, 10);
    let at_halt = r.desk.calls_at_halt.lock().unwrap().expect("halted");
    assert_eq!(
        r.desk.total(),
        at_halt,
        "the fake backend got 0 calls after Halt"
    );
    let spans = r.spans();
    let denies: Vec<_> = spans.iter().filter(|s| s.decision == "deny").collect();
    assert_eq!(denies.len(), 2, "both parks denied with a span");
    for d in &denies {
        assert_eq!(
            (d.tool.as_str(), d.result.as_str()),
            ("click", "halt — fail-closed Deny")
        );
        assert_eq!(d.episode, ep.id);
    }
    assert_eq!(r.parks.withdrawn.lock().unwrap().len(), 2);
    assert!(ep.parks.is_empty());
    let end = spans.last().unwrap();
    assert_eq!(
        (end.decision.as_str(), end.result.as_str()),
        ("end", "halt")
    );
    // A halted episode stays ended.
    r.desk.halt.store(false, Ordering::SeqCst);
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Halt)
    );
    assert_eq!(r.desk.total(), at_halt);
}

#[test]
fn steer_at_step_5_keeps_the_episode_id_and_the_parks() {
    let mut r = rig(
        "steer",
        Box::new(|n| match n {
            2 => Act::HardClick,
            n if n < 9 => Act::Click(n as u32),
            _ => Act::Done,
        }),
    );
    r.model.steer = Some((4, r.steer.clone()));
    r.model.answer_at = Some((7, Arc::clone(&r.parks), true));
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let id = ep.id.clone();
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(ep.id, id);
    let spans = r.spans();
    assert!(spans.iter().all(|s| s.episode == id));
    let goals: Vec<&str> = spans
        .iter()
        .filter(|s| is_step(s))
        .map(|s| s.goal_step.as_str())
        .collect();
    assert_eq!(
        goals[4], "Turn on Wi-Fi in Settings",
        "step 5 was proposed before the Steer landed"
    );
    assert_eq!(goals[5], "now open the Wi-Fi page");
    // The park from step 3 outlived the Steer and was approved later, once.
    assert!(!spans.iter().any(|s| s.decision == "deny"));
    let ran = spans.iter().find(|s| s.decision == "approve").unwrap();
    assert!(ran.hard_approved);
    assert_eq!(
        (ran.tool.as_str(), ran.goal_step.as_str()),
        ("click", "Turn on Wi-Fi in Settings")
    );
    let sends: Vec<_> = r
        .desk
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, a)| a.get("label").is_some())
        .cloned()
        .collect();
    assert_eq!(sends.len(), 1);
}

/// The text message (input 2) of every worker call: goal step, note, observation.
fn nows(m: &FakeModel) -> Vec<String> {
    m.worker_calls
        .lock()
        .unwrap()
        .iter()
        .map(|r| first_text(r, 2))
        .collect()
}

#[test]
fn a_100_step_episode_runs_to_verified_with_no_pause() {
    let r = rig("hundred", clicks_then_done(100));
    let mut ep = r.episode("Sort the photos");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(r.desk.count("click"), 100);
    assert_eq!(ep.steps, 100);
    let spans = r.spans();
    assert_eq!(spans.iter().filter(|s| is_step(s)).count(), 100);
    assert!(
        !spans.iter().any(|s| s.decision == "pause"),
        "no pause span"
    );
    assert!(
        !spans
            .iter()
            .any(|s| s.tool == crate::harness::RECOVERY_TOOL),
        "every click moved: no re-plan"
    );
    assert!(r.parks.posted.lock().unwrap().is_empty(), "no card");
    assert_eq!(
        spans.last().unwrap().claim,
        "Desktop session · 100 steps · 1 min"
    );
}

#[test]
fn an_episode_past_30_minutes_keeps_going() {
    let mut r = rig("long", clicks_then_done(10));
    r.model.tick_ms = 5 * 60_000;
    let mut ep = r.episode("Sort the photos");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(r.desk.count("click"), 10);
    // Eleven worker calls five minutes apart: 55 minutes.
    assert_eq!(
        r.spans().last().unwrap().claim,
        "Desktop session · 10 steps · 55 min"
    );
}

/// A stuck episode stops. Clicks that change nothing re-plan after every
/// 5th; the third re-plan in a row with nothing moved ends it with a note
/// that names the goal and the reason, before any check runs.
#[test]
fn clicks_that_change_nothing_replan_twice_then_the_third_ends_with_a_named_note() {
    let mut r = rig("stall", clicks_then_done(20));
    r.desk.still = true;
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Unconfirmed));
    assert_eq!(
        out.reply,
        "Couldn't finish: Turn on Wi-Fi in Settings — stopped after 3 re-plans without progress \
         (no_progress: 5 steps in a row changed nothing)"
    );
    assert_eq!(r.desk.count("click"), 15);
    assert_eq!(r.model.worker_calls.lock().unwrap().len(), 15);
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 0, "no check ran");
    let spans = r.spans();
    assert!(spans
        .iter()
        .filter(|s| is_step(s))
        .all(|s| s.ui_changed == Some(false)));
    let replans: Vec<_> = spans
        .iter()
        .filter(|s| s.tool == crate::harness::RECOVERY_TOOL)
        .collect();
    assert_eq!(replans.len(), 2, "the third re-plan ends instead");
    for s in &replans {
        assert_eq!(
            (
                s.decision.as_str(),
                s.result.as_str(),
                s.approval_class.as_str()
            ),
            ("replan", "replan", "soft")
        );
        assert!(
            s.args_redacted.contains(r#""detector":"no_progress""#),
            "{}",
            s.args_redacted
        );
        assert_eq!(s.claim, "no_progress: 5 steps in a row changed nothing");
    }
    assert!(!spans.iter().any(|s| s.decision == "pause"));
    assert!(r.parks.posted.lock().unwrap().is_empty(), "no card");
    let told: Vec<usize> = nows(&r.model)
        .iter()
        .enumerate()
        .filter(|(_, t)| t.contains(&format!("Loadout's check: {REPLAN_NOTE}")))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        told,
        vec![5, 10],
        "the worker is told to re-plan after the 5th and 10th still click"
    );
    let efforts: Vec<String> = worker_tokens(&spans).into_iter().map(|(_, e)| e).collect();
    assert_eq!(
        efforts,
        [
            vec!["low"; 5],
            vec!["medium"; 3],
            vec!["low"; 2],
            vec!["medium"; 3],
            vec!["low"; 2],
        ]
        .concat(),
        "two step-up windows of three calls, then the end"
    );
    let end = spans.last().unwrap();
    assert_eq!(
        (
            end.tool.as_str(),
            end.decision.as_str(),
            end.result.as_str()
        ),
        (EPISODE_TOOL, "end", "unconfirmed")
    );
    assert_eq!(ep.ended, Some(EpisodeEnd::Unconfirmed));
    assert_eq!(
        ep.replans,
        Some((3, "no_progress: 5 steps in a row changed nothing".into()))
    );
}

/// Looking is not progress: a still screen with a fresh screenshot every
/// sixth step re-plans after each five still clicks, and the third
/// re-plan still ends it.
#[test]
fn screenshots_between_still_clicks_do_not_reset_the_replan_count() {
    let mut r = rig(
        "stall-shots",
        Box::new(|n| match n {
            n if n >= 60 => Act::Done,
            n if n % 6 == 0 => Act::Shot,
            n => Act::Click(n as u32),
        }),
    );
    r.desk.still = true;
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Unconfirmed));
    assert_eq!(
        out.reply,
        "Couldn't finish: Turn on Wi-Fi in Settings — stopped after 3 re-plans without progress \
         (no_progress: 5 steps in a row changed nothing)"
    );
    // Shots at calls 0, 6 and 12; still clicks 1-5, 7-11 and 13-17.
    assert_eq!(r.model.worker_calls.lock().unwrap().len(), 18);
    assert_eq!(r.desk.count("click"), 15);
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 0);
    let replans = recoveries(&r.spans());
    assert_eq!(
        replans,
        vec![
            (
                "replan".to_string(),
                "no_progress".to_string(),
                "no_progress: 5 steps in a row changed nothing".to_string()
            );
            2
        ]
    );
    assert_eq!(
        ep.replans,
        Some((3, "no_progress: 5 steps in a row changed nothing".into()))
    );
}

#[test]
fn a_hard_park_approved_after_the_turn_ended_runs_once_on_the_resume_prompt() {
    let r = rig(
        "resume",
        Box::new(|n| match n {
            0 => Act::HardClick,
            1 => Act::Say,
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Reply to the thread");
    let mut view = EpisodeView::default();
    assert_eq!(r.run(&mut ep, &mut view).stop, EpisodeStop::Waiting);
    assert_eq!(r.desk.count("click"), 0, "parked, not run");
    assert_eq!(ep.parks.len(), 1);
    // The user approves on the card after the turn ended, then the cabin
    // sends the resume prompt: no Steer, same goal step.
    r.parks.answer_all(true);
    let out = r.run(&mut ep, &mut view);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let sends: Vec<_> = r
        .desk
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, a)| a.get("label").is_some())
        .cloned()
        .collect();
    assert_eq!(sends.len(), 1, "the approved Delete ran once");
    let spans = r.spans();
    let ran: Vec<_> = spans.iter().filter(|s| s.decision == "approve").collect();
    assert_eq!(ran.len(), 1);
    assert_eq!(
        (ran[0].tool.as_str(), ran[0].goal_step.as_str()),
        ("click", "Reply to the thread")
    );
    assert!(ran[0].hard_approved);
    let last = nows(&r.model).pop().unwrap();
    assert!(
        last.starts_with("Step 2 of this episode.\nGoal step: Reply to the thread\n"),
        "{last}"
    );
    assert!(ep.parks.is_empty());
}

#[test]
fn verify_gets_only_the_goal_and_the_observation_and_a_reject_stays_flagged() {
    let mut r = rig(
        "verify",
        Box::new(|n| match n {
            0 => Act::Click(5),
            1 => Act::Done,
            _ => Act::Say,
        }),
    );
    r.model.judge_says = "REJECT: the Wi-Fi toggle is still off";
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Waiting);
    let judge = r.model.judge_calls.lock().unwrap();
    assert_eq!(judge.len(), 1);
    let body = serde_json::to_string(&responses_body(&judge[0])).unwrap();
    assert!(body.contains("Goal:\\nTurn on Wi-Fi in Settings"), "{body}");
    assert!(
        body.contains("Final observation:\\nwindows: Settings, Terminal\\nscreenshot sha256: "),
        "{body}"
    );
    assert!(!body.contains(WORKER_THOUGHT), "{body}");
    assert!(
        !body.contains("All set"),
        "the worker's own words stay out: {body}"
    );
    assert!(
        !body.contains("Episode so far"),
        "the view stays out: {body}"
    );
    assert!(
        !body.contains("FRAME"),
        "the screenshot image stays out: {body}"
    );
    assert!(!body.contains("\"tools\":[{"), "{body}");
    assert_eq!(judge[0].effort.as_deref(), Some("low"));
    let spans = r.spans();
    let check = spans.iter().find(|s| s.tool == VERIFY_TOOL).unwrap();
    assert_eq!(
        (check.result.as_str(), check.claim.as_str()),
        ("fail", "the Wi-Fi toggle is still off")
    );
    let found = done_without_criteria(&spans);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].detector, DONE_WITHOUT_CRITERIA);
    assert!(
        found[0].evidence[0].quote.contains("GOAL_COMPLETE"),
        "{:?}",
        found[0].evidence
    );
    // The reject went to the 1a ladder: one retry with the checker's reason.
    let rung = spans
        .iter()
        .find(|s| s.tool == crate::harness::RECOVERY_TOOL)
        .unwrap();
    assert_eq!(rung.decision, "retry");
    let retry = r.model.worker_calls.lock().unwrap()[2].clone();
    assert!(
        first_text(&retry, 2).contains("The independent check said: the Wi-Fi toggle is still off")
    );
    assert_eq!(ep.ended, None);
}

/// The view message (input 1) of every worker call.
fn views(m: &FakeModel) -> Vec<String> {
    m.worker_calls
        .lock()
        .unwrap()
        .iter()
        .map(|r| first_text(r, 1))
        .collect()
}

#[test]
fn sixty_steps_stay_under_the_budget_and_the_prefix_holds_between_folds() {
    let budget = 3_000;
    let r = rig("budget", clicks_then_done(60));
    let mut ep = r.episode("Sort the photos");
    let mut view = EpisodeView::new(budget);
    assert_eq!(
        r.run(&mut ep, &mut view).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    let views = views(&r.model);
    assert_eq!(views.len(), 61);
    for v in &views {
        assert!(
            v.len() <= budget,
            "{} bytes over the {budget}-byte budget",
            v.len()
        );
    }
    let folds = r.spans().iter().filter(|s| s.decision == "fold").count();
    assert!(folds > 10, "a 3,000-byte view must fold: {folds}");
    let stable = views.windows(2).filter(|w| w[1].starts_with(&w[0])).count();
    assert!(
        stable >= 60 - folds,
        "{stable} stable of 60 with {folds} folds"
    );
    // Byte-identical wire prefix (system + view) between two steps with no fold.
    let calls = r.model.worker_calls.lock().unwrap();
    let wire = |req: &ResponsesRequest| {
        serde_json::to_string(&crate::client::input_wire_value(&req.input[..2])).unwrap()
    };
    let (a, b) = (wire(&calls[1]), wire(&calls[2]));
    // Everything up to the end of the older view's text is byte-identical.
    let cut = a.rfind(r#"","type":"input_text"}],"role":"user""#).unwrap();
    assert_eq!(a[..cut], b[..cut]);
    for req in calls.iter() {
        assert_eq!(
            first_text(req, 0),
            calls[0]
                .input
                .first()
                .map(|_| first_text(&calls[0], 0))
                .unwrap()
        );
    }
    let fold = r.model.fold_calls.lock().unwrap();
    assert!(!fold.is_empty());
    assert_eq!(fold[0].effort.as_deref(), Some("low"));
    let spans = r.spans();
    let f = spans.iter().find(|s| s.decision == "fold").unwrap();
    assert_eq!(f.tokens.as_ref().unwrap().class, "background:compact");
}

#[test]
fn the_default_budget_never_folds_a_short_episode_and_the_prefix_is_identical() {
    let r = rig("default", clicks_then_done(10));
    let mut ep = r.episode("Sort the photos");
    let mut view = EpisodeView::default();
    assert_eq!(view.budget(), VIEW_BUDGET_BYTES);
    assert_eq!(VIEW_BUDGET_BYTES, 48_000);
    r.run(&mut ep, &mut view);
    let views = views(&r.model);
    assert!(views.windows(2).all(|w| w[1].starts_with(&w[0])));
    assert!(r.model.fold_calls.lock().unwrap().is_empty());
}

#[test]
fn zoom_opens_a_fold_into_its_two_children_and_a_step_into_its_raw_span() {
    let r = rig(
        "zoom",
        Box::new(|n| match n {
            n if n < 12 => Act::Click(n as u32),
            12 => Act::Zoom("f1-2"),
            13 => Act::Zoom("s3"),
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Sort the photos");
    let mut view = EpisodeView::new(1_000);
    r.run(&mut ep, &mut view);
    let s1 = view.node("s1").unwrap().clone();
    let s2 = view.node("s2").unwrap().clone();
    assert_eq!(
        view.zoom("f1-2", 1).unwrap(),
        format!("[s1] {}\n[s2] {}\n", s1.text, s2.text)
    );
    let spans = r.spans();
    let zooms: Vec<_> = spans.iter().filter(|s| s.tool == ZOOM_TOOL).collect();
    assert_eq!(zooms.len(), 2);
    assert_eq!(zooms[0].decision, "allow");
    assert!(
        zooms[0].result.starts_with("[s1] #1 goal="),
        "{}",
        zooms[0].result
    );
    let raw: Value = serde_json::from_str(&view.zoom("s3", 1).unwrap()).unwrap();
    assert_eq!(
        (raw["tool"].as_str(), raw["claim"].as_str()),
        (Some("click"), Some("episode step 3"))
    );
    assert_eq!(raw["episode"].as_str(), Some(ep.id.as_str()));
    // zoom is a read: the desktop never saw it.
    assert_eq!(r.desk.count("zoom"), 0);
    assert_eq!(r.desk.count("click"), 12);
}

/// The worker's next steps see a read's head and tail (redacted),
/// past the 120 chars its step line and span keep. A click leaves it there;
/// the next read replaces it.
#[test]
fn a_read_reaches_the_next_steps_head_and_tail_redacted_while_spans_keep_120() {
    let r = rig(
        "read-output",
        Box::new(|n| match n {
            0 => Act::Read("notes.txt"),
            1 => Act::Click(5),
            2 => Act::Read("short.txt"),
            _ => Act::Done,
        }),
    );
    let mut notes = String::from("HEAD-MARK key sk-abcdefghijklmnopqrstuv\n");
    for i in 0..100 {
        notes.push_str(&format!("row {i:03} {}\n", "x".repeat(60)));
    }
    notes.push_str("TAIL-MARK\n");
    std::fs::write(r.dir.join("notes.txt"), notes).unwrap();
    std::fs::write(r.dir.join("short.txt"), "only line\n").unwrap();
    let mut ep = r.episode("Find the config file");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let nows = nows(&r.model);
    assert_eq!(nows.len(), 4);
    assert!(!nows[0].contains("Latest output of"), "{}", nows[0]);
    for want in [
        "Latest output of [s1] read_file:\n1|HEAD-MARK key [redacted]\n",
        "|TAIL-MARK\n(Read a smaller part to see what was clipped.)\n",
        " chars clipped …]",
    ] {
        assert!(nows[1].contains(want), "{want:?} in {}", nows[1]);
    }
    assert!(
        !nows[1].contains("sk-abcdefghijklmnopqrstuv"),
        "{}",
        nows[1]
    );
    assert!(!nows[1].contains("row 050"), "the middle is clipped");
    let shown = nows[1]
        .split("Latest output of [s1] read_file:\n")
        .nth(1)
        .and_then(|t| t.split("\nLatest observation:").next())
        .unwrap();
    // The read is 7,234 chars once redacted: 2,000 from each end are kept.
    let marker = "\n[… 3234 chars clipped …]\n";
    let hint = "\n(Read a smaller part to see what was clipped.)";
    assert!(shown.contains(marker), "{shown}");
    assert_eq!(
        shown.chars().count(),
        OUTPUT_PROMPT_CAP + marker.chars().count() + hint.chars().count()
    );
    assert_eq!(OUTPUT_PROMPT_CAP, 4_000);
    // A click shows nothing of its own: the read stays.
    assert!(nows[2].contains("Latest output of [s1] read_file:\n1|HEAD-MARK"));
    assert!(
        nows[3].contains("Latest output of [s3] read_file:\n1|only line\nLatest observation:"),
        "{}",
        nows[3]
    );
    assert!(!nows[3].contains("[s1] read_file"), "{}", nows[3]);
    // The step line and the span still keep 120 chars.
    let spans = r.spans();
    let first = spans.iter().find(|s| s.tool == "read_file").unwrap();
    assert_eq!(first.result.chars().count(), STEP_RESULT_CAP);
    assert_eq!(STEP_RESULT_CAP, 120);
    // Those 120 chars are redacted too, in the span and in the view line.
    assert!(
        first.result.contains("HEAD-MARK key [redacted]"),
        "{}",
        first.result
    );
    for text in std::iter::once(first.result.as_str()).chain(nows.iter().map(String::as_str)) {
        assert!(!text.contains("sk-abcdefghij"), "{text}");
    }
}

/// One batch is one slot: two reads and a click in one turn both reach
/// the next step, sharing the cap; the next batch's read replaces both.
#[test]
fn every_read_of_a_sequential_batch_reaches_the_next_step() {
    let r = rig(
        "batch-output",
        Box::new(|n| match n {
            0 => Act::ReadsAndClick("a.txt", "b.txt"),
            1 => Act::Read("a.txt"),
            _ => Act::Done,
        }),
    );
    std::fs::write(r.dir.join("a.txt"), "alpha line\n").unwrap();
    let b = format!("{}B-TAIL\n", format!("{}\n", "b".repeat(100)).repeat(30));
    std::fs::write(r.dir.join("b.txt"), b).unwrap();
    let mut ep = r.episode("Find the config file");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(r.desk.count("click"), 1);
    let nows = nows(&r.model);
    assert_eq!(nows.len(), 3);
    assert!(
        nows[1].contains("Latest output of [s1] read_file:\n1|alpha line\nLatest output of [s2] read_file:\n1|bbb"),
        "{}",
        nows[1]
    );
    // Each of the two gets half of OUTPUT_PROMPT_CAP: b.txt (3,120 chars
    // read) is clipped to 2,000 with its tail kept.
    assert!(
        nows[1].contains("\n[… 1120 chars clipped …]\n"),
        "{}",
        nows[1]
    );
    assert!(nows[1].contains("31|B-TAIL\n(Read a smaller part to see what was clipped.)\n"));
    assert!(!nows[1].contains("[s3]"), "the click holds nothing");
    assert_eq!(
        nows[2].matches("Latest output of [").count(),
        1,
        "{}",
        nows[2]
    );
    assert!(nows[2].contains("Latest output of [s4] read_file:\n1|alpha line\n"));
}

/// What `zoom` opens reaches the next step whole, not 120 chars of it.
#[test]
fn zoom_output_reaches_the_next_step_whole() {
    let r = rig(
        "zoom-output",
        Box::new(|n| match n {
            n if n < 12 => Act::Click(n as u32),
            12 => Act::Zoom("f1-2"),
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Sort the photos in the Pictures folder by the date they were taken");
    let mut view = EpisodeView::new(1_000);
    let out = r.run(&mut ep, &mut view);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let opened = view.zoom("f1-2", 1).unwrap();
    assert!(opened.chars().count() > STEP_RESULT_CAP, "{opened}");
    let nows = nows(&r.model);
    assert_eq!(nows.len(), 14);
    assert!(!nows[12].contains("Latest output of"), "{}", nows[12]);
    assert!(
        nows[13].contains(&format!(
            "Latest output of [s13] zoom:\n{}\nLatest observation:",
            opened.trim_end()
        )),
        "{}",
        nows[13]
    );
    assert!(nows[13].contains("Latest output of [s13] zoom:\n[s1] #1 goal="));
    assert!(nows[13].contains("\n[s2] #2 goal="));
}

#[test]
fn folds_and_spans_never_hold_a_typed_value() {
    let r = rig(
        "typed",
        Box::new(|n| match n {
            n if n < 30 && n % 3 == 0 => Act::Type,
            n if n < 30 => Act::Click(n as u32),
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Fill the form");
    let mut view = EpisodeView::new(1_500);
    r.run(&mut ep, &mut view);
    assert_eq!(r.desk.count("type"), 10, "the value was typed");
    let file = std::fs::read_to_string(crate::harness::span_path(&r.dir, CHAT)).unwrap();
    assert!(!file.contains(TYPED));
    assert!(
        file.contains(r#"{\"chars\":22}"#),
        "typed text is kept as its length"
    );
    assert!(!view.render().contains(TYPED));
    let folds = r.model.fold_calls.lock().unwrap();
    assert!(!folds.is_empty());
    for f in folds.iter() {
        let body = serde_json::to_string(&responses_body(f)).unwrap();
        assert!(!body.contains(TYPED), "{body}");
        assert!(!body.contains("FRAME"), "no screenshot in a fold: {body}");
    }
    for n in view.lines() {
        assert!(!n.text.contains(TYPED));
        assert!(n.text.len() <= FOLD_CAP_BYTES);
    }
}

#[test]
fn a_fan_out_runs_at_most_20_reads_and_counts_its_returns() {
    let r = rig(
        "fan",
        Box::new(|n| if n == 0 { Act::Reads(25) } else { Act::Done }),
    );
    let mut ep = r.episode("Find the config file");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    // Every read fails alike, so the loop check re-plans every 3rd; one
    // batch the worker sent at once is one re-plan, not the stuck end.
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(
        ep.replans,
        Some((
            1,
            "replan: 3 steps failed with 'failed: target_file is required (fan-out 20/20 returned)'"
                .into()
        )),
        "{:?}",
        ep.replans
    );
    let spans = r.spans();
    let reads: Vec<_> = spans.iter().filter(|s| s.tool == "read_file").collect();
    assert_eq!(reads.len(), 20);
    assert!(
        reads
            .iter()
            .all(|s| s.result.ends_with("(fan-out 20/20 returned)")),
        "{}",
        reads[0].result
    );
    assert_eq!(ep.steps, 20);
    // The next step sees every read it ran, and none it didn't.
    let next = &nows(&r.model)[1];
    assert!(
        next.contains("Latest output of [s1] read_file:\n"),
        "{next}"
    );
    assert!(
        next.contains("Latest output of [s20] read_file:\n"),
        "{next}"
    );
    assert!(!next.contains("[s21]"), "{next}");
    assert_eq!(next.matches("Latest output of [").count(), 20);
    let outs = fan_out(vec![
        Box::new(|| ToolOutput::ok("a")),
        Box::new(|| -> ToolOutput { panic!("worker died") }),
        Box::new(|| ToolOutput::ok("c")),
    ]);
    assert_eq!(outs.len(), 3, "a dead worker still has its row");
    assert_eq!(outs[1], ToolOutput::err(DEAD_WORKER));
    assert_eq!((outs[0].text.as_str(), outs[2].text.as_str()), ("a", "c"));
}

#[test]
fn idle_stall_and_header_are_named_and_progress_resets_the_stall() {
    assert_eq!(
        (
            EPISODE_IDLE.as_secs(),
            FANOUT_CAP,
            STALL_REPLAN,
            STEP_UP_STEPS
        ),
        (600, 20, 5, 3)
    );
    let mut ep = Episode::begin("ep-1", CHAT, "Go", T0, &[]);
    assert!(!ep.idle(T0 + 599_999));
    assert!(ep.idle(T0 + 600_000));
    ep.steps = 12;
    assert_eq!(
        ep.header(T0 + 4 * 60_000 + 5_000),
        "Desktop session · 12 steps · 4 min"
    );
    assert_eq!(
        episode_header(1, std::time::Duration::ZERO),
        "Desktop session · 1 step · 0 min"
    );
    // A screen change or a quiet success moves; no change or a failure doesn't; a park is neutral.
    for _ in 0..4 {
        assert!(!ep.note_progress("allow", Some(false), false));
    }
    assert!(!ep.note_progress("park", None, false));
    assert_eq!(ep.stall, 4);
    assert!(
        ep.note_progress("deny", None, true),
        "the 5th step with no progress re-plans"
    );
    assert_eq!(ep.stall, 0);
    assert!(!ep.note_progress("allow", None, true));
    assert!(!ep.note_progress("allow", Some(true), true));
    assert_eq!(ep.stall, 0, "the screen changed");
    assert!(!ep.note_progress("allow", Some(false), false));
    assert!(!ep.note_progress("allow", None, false));
    assert_eq!(
        ep.stall, 0,
        "a read with no screen reading that worked moved"
    );
    let held = vec!["hunter2222".to_string()];
    let secret = Episode::begin(
        "ep-2",
        CHAT,
        "Log in with hunter2222 and sk-abcdefghijklmnopqrstuv",
        T0,
        &held,
    );
    assert!((secret.goal) == ("Log in with [redacted] and [redacted]"));
    let shape = StepShape {
        goal_step: "Go".into(),
        tool: "click".into(),
        decision: "allow".into(),
        ui_changed: Some(false),
        result: "click ok".into(),
    };
    assert_eq!(
        shape.line(3),
        r#"#3 goal="Go" tool=click decision=allow ui_changed=false result="click ok""#
    );
    assert!(new_episode_id(T0).starts_with("ep-1a3185c5000-"));
}

/// Re-plans count up until a step moves or the user steers; a park is
/// neutral. The third in a row says the episode is stuck.
#[test]
fn note_replan_ends_on_the_third_with_nothing_moving_and_a_move_or_a_steer_starts_over() {
    assert_eq!(REPLAN_END, 3);
    let mut ep = Episode::begin("ep-1", CHAT, "Turn on Wi-Fi in Settings", T0, &[]);
    assert_eq!(ep.replans, None);
    // Each re-plan below comes after the worker was asked again.
    let replan = |ep: &mut Episode, why: &str| {
        let stuck = ep.note_replan(why);
        ep.note_asked();
        stuck
    };
    assert!(!replan(&mut ep, "a"));
    assert!(!replan(&mut ep, "b"));
    assert!(!ep.stuck());
    assert!(!ep.note_progress("allow", Some(true), false));
    assert_eq!(ep.replans, None, "a step that moved starts over");
    assert!(!replan(&mut ep, "a"));
    assert!(!replan(&mut ep, "b"));
    ep.steer("now open the Wi-Fi page", &[]);
    assert_eq!(ep.replans, None, "the user's own words start over");
    assert!(!replan(&mut ep, "a"));
    assert!(!ep.note_replan("b"));
    ep.steer("   ", &[]);
    assert_eq!(
        ep.replans,
        Some((2, "b".into())),
        "an empty Steer is no Steer"
    );
    assert!(!ep.note_progress("park", None, false));
    assert!(!ep.note_progress("allow", Some(false), false));
    assert!(!ep.note_progress("deny", None, true));
    assert_eq!(
        ep.replans,
        Some((2, "b".into())),
        "a park, a still step or a deny move nothing"
    );
    assert!(!ep.note_replan("c"), "not asked since: the same re-plan");
    assert_eq!(ep.replans, Some((2, "c".into())));
    ep.note_asked();
    assert!(ep.note_replan("d"));
    assert_eq!(ep.replans, Some((3, "d".into())));
    assert!(ep.stuck());
}

#[test]
fn stop_during_a_worker_call_ends_the_episode_and_denies_its_parks() {
    let mut r = rig(
        "stop-mid-call",
        Box::new(|n| match n {
            0 => Act::HardClick,
            _ => Act::Click(n as u32),
        }),
    );
    r.model.cancel_at = Some((1, r.cancel.clone()));
    let mut ep = r.episode("Reply to the thread");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Stop));
    assert_eq!(ep.ended, Some(EpisodeEnd::Stop));
    let park = format!("{PARK_PREFIX}{}-1", ep.id);
    assert_eq!(*r.parks.withdrawn.lock().unwrap(), vec![park]);
    let spans = r.spans();
    let deny = spans
        .iter()
        .find(|s| s.decision == "deny")
        .expect("the parked Delete is denied");
    assert_eq!(
        (deny.tool.as_str(), deny.result.as_str()),
        ("click", "stopped — fail-closed Deny")
    );
    assert_eq!(r.desk.count("click"), 0, "the parked Delete never ran");
    assert!(ep.parks.is_empty());
}

#[test]
fn workspace_deny_rules_hold_inside_an_episode() {
    let mut r = rig(
        "policy",
        Box::new(|n| match n {
            0 => Act::Shell("echo episode-policy"),
            _ => Act::Done,
        }),
    );
    let mut policy = crate::perm::Policy::empty();
    policy
        .rules
        .push(crate::perm::parse_rule("Bash(echo *)", crate::perm::Action::Deny).unwrap());
    r.perms = Some(policy);
    let mut ep = r.episode("Say hi in a terminal");
    r.run(&mut ep, &mut EpisodeView::default());
    let spans = r.spans();
    let step = spans
        .iter()
        .find(|s| s.tool == "run_terminal_command")
        .expect("the shell step is logged");
    assert_eq!(
        step.decision, "deny",
        "Always mode still obeys a deny rule: {}",
        step.result
    );
}

#[test]
fn a_desktop_task_cannot_ask_for_a_merge() {
    let r = rig(
        "merge",
        Box::new(|n| match n {
            0 => Act::Merge,
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Merge the helper's work");
    r.run(&mut ep, &mut EpisodeView::default());
    let spans = r.spans();
    let step = spans
        .iter()
        .find(|s| s.tool == "merge_subagent_work")
        .expect("the merge step is logged");
    assert_eq!(step.decision, "deny");
    assert_eq!(
        step.result,
        "a desktop task can't ask for a merge: helper work is merged from the chat's Tasks panel"
    );
    assert_eq!(step.approval_class, "merge_work");
    // No card: there is nothing for the person to say yes to.
    assert_eq!(r.parks.posted.lock().unwrap().len(), 0);
    assert_eq!(r.asks.lock().unwrap().len(), 0);
}

#[test]
fn a_long_goal_reaches_the_worker_and_the_checker_whole_and_spans_keep_200() {
    let r = rig("long-goal", clicks_then_done(1));
    let goal = format!(
        "Open Settings, then {} and finally turn on Wi-Fi",
        "check the network list carefully, ".repeat(10)
    );
    assert!(goal.chars().count() > 300);
    let mut ep = r.episode(&goal);
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let worker =
        serde_json::to_string(&responses_body(&r.model.worker_calls.lock().unwrap()[0])).unwrap();
    assert!(
        worker.contains("finally turn on Wi-Fi"),
        "the worker sees the end of the goal"
    );
    let judge =
        serde_json::to_string(&responses_body(&r.model.judge_calls.lock().unwrap()[0])).unwrap();
    assert!(
        judge.contains("finally turn on Wi-Fi"),
        "the checker judges the whole goal"
    );
    for s in r.spans() {
        assert!(
            s.goal_step.chars().count() <= GOAL_CAP,
            "{}",
            s.goal_step.chars().count()
        );
    }
    assert_eq!(
        r.spans()
            .iter()
            .find(|s| is_step(s))
            .unwrap()
            .goal_step
            .chars()
            .count(),
        GOAL_CAP
    );
}

/// The `harness_recovery` spans in order: (decision, detector, claim).
fn recoveries(spans: &[crate::harness::Span]) -> Vec<(String, String, String)> {
    spans
        .iter()
        .filter(|s| s.tool == crate::harness::RECOVERY_TOOL)
        .map(|s| {
            let args: Value = serde_json::from_str(&s.args_redacted).unwrap();
            (
                s.decision.clone(),
                args["detector"].as_str().unwrap_or("").to_string(),
                s.claim.clone(),
            )
        })
        .collect()
}

#[test]
fn a_claim_whose_sum_is_wrong_is_rejected_in_code_without_the_checker() {
    let mut r = rig(
        "wrong-sum",
        Box::new(|n| match n {
            0 => Act::Click(5),
            1 => Act::DoneWrongSum,
            2 => Act::Click(6),
            _ => Act::Done,
        }),
    );
    r.model.judge_says = "VERIFY_OK";
    let mut ep = r.episode("Clear the two cache folders");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let spans = r.spans();
    let checks: Vec<(&str, &str)> = spans
        .iter()
        .filter(|s| s.tool == VERIFY_TOOL)
        .map(|s| (s.result.as_str(), s.claim.as_str()))
        .collect();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].0, "fail");
    assert!(
        checks[0].1.contains("2 + 3 = 6") && checks[0].1.contains("comes to 5"),
        "{}",
        checks[0].1
    );
    assert_eq!(checks[1].0, "pass");
    // Only the second claim needed the checker's call.
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 1);
}

#[test]
fn a_reject_with_no_finding_replans_with_the_reason_and_later_verifies() {
    let mut r = rig(
        "reject-replan",
        Box::new(|n| match n {
            0 => Act::Click(5),
            1 => Act::DoneSelfChecked,
            2 => Act::Click(6),
            _ => Act::Done,
        }),
    );
    r.model.judge_says = "REJECT: notes.txt is not saved";
    r.model.judge_later = Some((1, "VERIFY_OK"));
    let mut ep = r.episode("Save notes.txt in the editor");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(
        out.stop,
        EpisodeStop::Ended(EpisodeEnd::Verified),
        "a reject never leaves it waiting"
    );
    let spans = r.spans();
    assert_eq!(
        recoveries(&spans),
        vec![(
            "replan".to_string(),
            "verify_reject".to_string(),
            "verify_reject: notes.txt is not saved".to_string()
        )]
    );
    let replan = spans
        .iter()
        .find(|s| s.tool == crate::harness::RECOVERY_TOOL)
        .unwrap();
    assert_eq!(replan.origin, crate::harness::Origin::Repair);
    let next = r.model.worker_calls.lock().unwrap()[2].clone();
    assert!(
        first_text(&next, 2).contains(&format!(
            "Loadout's check: {REPLAN_NOTE} The independent check said: notes.txt is not saved"
        )),
        "{}",
        first_text(&next, 2)
    );
    let checks: Vec<&str> = spans
        .iter()
        .filter(|s| s.tool == VERIFY_TOOL)
        .map(|s| s.result.as_str())
        .collect();
    assert_eq!(checks, vec!["fail", "pass"]);
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 2);
    assert_eq!(ep.ended, Some(EpisodeEnd::Verified));
}

#[test]
fn a_checker_that_cannot_run_is_retried_then_escalated_and_passes() {
    let mut r = rig("checker-escalate", clicks_then_done(1));
    r.model.judge_errors = 2;
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 3);
    let spans = r.spans();
    let rec = recoveries(&spans);
    assert_eq!(rec.len(), 2);
    assert_eq!(
        (rec[0].0.as_str(), rec[0].1.as_str()),
        ("retry", "checker_error")
    );
    assert_eq!(
        (rec[1].0.as_str(), rec[1].1.as_str()),
        ("escalate", "checker_error")
    );
    assert!(
        rec[0].2.starts_with("checker_error: ") && rec[0].2.contains("checker offline"),
        "{}",
        rec[0].2
    );
    let check = spans.iter().find(|s| s.tool == VERIFY_TOOL).unwrap();
    assert_eq!(check.result, "pass");
    assert_eq!(
        check.tokens.as_ref().unwrap().class,
        "episode:step",
        "the last try routes as the worker's class"
    );
    assert_eq!(
        r.model.worker_calls.lock().unwrap().len(),
        2,
        "the worker was not sent back"
    );
}

#[test]
fn a_checker_still_down_after_escalating_replans_as_checker_unavailable() {
    let mut r = rig("checker-down", Box::new(|_| Act::Done));
    r.model.judge_errors = 3;
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let rec = recoveries(&r.spans());
    let decisions: Vec<(&str, &str)> = rec
        .iter()
        .map(|(d, det, _)| (d.as_str(), det.as_str()))
        .collect();
    assert_eq!(
        decisions,
        vec![
            ("retry", "checker_error"),
            ("escalate", "checker_error"),
            ("replan", "verify_reject")
        ]
    );
    assert_eq!(rec[2].2, "verify_reject: checker unavailable");
    let next = r.model.worker_calls.lock().unwrap()[1].clone();
    assert!(
        first_text(&next, 2).contains("The independent check said: checker unavailable"),
        "{}",
        first_text(&next, 2)
    );
    assert_eq!(
        r.model.judge_calls.lock().unwrap().len(),
        4,
        "three tries, then the next claim's check"
    );
}

#[test]
fn the_same_reject_three_times_on_an_unchanged_screen_ends_with_a_named_note() {
    let mut r = rig("same-reject", Box::new(|_| Act::Done));
    r.desk.still = true;
    r.model.judge_says = "REJECT: the Wi-Fi toggle is still off";
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Unconfirmed));
    assert_eq!(
        out.reply,
        "Couldn't confirm: Turn on Wi-Fi in Settings — checker says the Wi-Fi toggle is still off"
    );
    assert_eq!(ep.ended, Some(EpisodeEnd::Unconfirmed));
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 3);
    let spans = r.spans();
    let end = spans.last().unwrap();
    assert_eq!(
        (
            end.tool.as_str(),
            end.decision.as_str(),
            end.result.as_str()
        ),
        (EPISODE_TOOL, "end", "unconfirmed")
    );
    assert!(r.parks.posted.lock().unwrap().is_empty(), "no card");
    assert_eq!(EpisodeEnd::Unconfirmed.as_str(), "unconfirmed");

    // The same reject while the screen keeps changing keeps going.
    let mut r = rig(
        "same-reject-moving",
        Box::new(|n| {
            if n % 2 == 0 {
                Act::Done
            } else {
                Act::Click(n as u32)
            }
        }),
    );
    r.model.judge_says = "REJECT: the Wi-Fi toggle is still off";
    r.model.judge_later = Some((4, "VERIFY_OK"));
    let mut ep = r.episode("Turn on Wi-Fi in Settings");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    assert_eq!(r.model.judge_calls.lock().unwrap().len(), 5);
}

#[test]
fn note_reject_counts_only_the_same_reason_on_the_same_screen() {
    let mut ep = Episode::begin("ep-r", CHAT, "Save notes.txt", T0, &[]);
    assert!(!ep.note_reject("not saved", "aaa"));
    assert!(!ep.note_reject("not saved", "aaa"));
    assert!(
        !ep.note_reject("not saved", "bbb"),
        "the screen changed: the count starts over"
    );
    assert!(
        !ep.note_reject("wrong folder", "bbb"),
        "another reason starts over"
    );
    assert!(!ep.note_reject("wrong folder", "bbb"));
    assert!(ep.note_reject("wrong folder", "bbb"));
    assert_eq!(
        ep.last_reject,
        Some(("wrong folder".into(), "bbb".into(), 3))
    );
}

fn worker_tokens(spans: &[crate::harness::Span]) -> Vec<(String, String)> {
    spans
        .iter()
        .filter(|s| is_step(s))
        .map(|s| {
            let t = s.tokens.as_ref().unwrap();
            (t.model.clone(), t.effort.clone())
        })
        .collect()
}

#[test]
fn a_save_button_that_does_nothing_replans_on_the_third_click_and_steps_up_for_three_steps() {
    let mut r = rig(
        "dead-save",
        Box::new(|n| match n {
            0..=2 => Act::ClickSave,
            3..=6 => Act::Click(n as u32),
            _ => Act::Done,
        }),
    );
    r.desk.still = true;
    let mut ep = r.episode("Save notes.txt in the editor");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let spans = r.spans();
    assert_eq!(
        recoveries(&spans),
        vec![("replan".into(), "repeat_call".into(), "replan: click 'Save' changed nothing 3×".into())],
        "one re-plan on the third click, before the stall backstop, and 1a's loop finding is not run twice"
    );
    let told: Vec<usize> = nows(&r.model)
        .iter()
        .enumerate()
        .filter(|(_, t)| t.contains(&format!("Loadout's check: {REPLAN_NOTE}")))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        told,
        vec![3],
        "the worker is told right after the third click"
    );
    let efforts: Vec<String> = worker_tokens(&spans).into_iter().map(|(_, e)| e).collect();
    assert_eq!(
        efforts,
        vec!["low", "low", "low", "medium", "medium", "medium", "low"],
        "three stepped-up calls, then back"
    );
    let marks: Vec<(String, String)> = spans
        .iter()
        .filter(|s| s.tool == EPISODE_TOOL && s.decision == "step_up")
        .map(|s| (s.result.clone(), s.claim.clone()))
        .collect();
    assert_eq!(
        marks,
        vec![(
            "grok-4.7".to_string(),
            "stepped up to grok-4.7 medium for 3 steps".to_string()
        )],
        "one quiet note naming the model"
    );
    assert!(
        r.parks.posted.lock().unwrap().is_empty(),
        "no card, no prompt"
    );
    assert_eq!(ep.step_up, 0);
}

#[test]
fn an_identical_failing_click_replans_on_the_second_try() {
    let mut r = rig(
        "failing-save",
        Box::new(|n| match n {
            0 | 1 => Act::ClickSave,
            2 => Act::Click(7),
            _ => Act::Done,
        }),
    );
    r.desk.fail_label = Some("Save");
    let mut ep = r.episode("Save notes.txt in the editor");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    let spans = r.spans();
    let steps: Vec<&str> = spans
        .iter()
        .filter(|s| is_step(s))
        .map(|s| s.result.as_str())
        .collect();
    assert_eq!(
        steps,
        vec![
            "failed: no such button",
            "failed: no such button",
            "click ok"
        ]
    );
    assert_eq!(
        recoveries(&spans),
        vec![(
            "replan".into(),
            "repeat_call".into(),
            "replan: click 'Save' failed 2×".into()
        )]
    );
    assert!(first_text(&r.model.worker_calls.lock().unwrap()[2], 2)
        .contains(&format!("Loadout's check: {REPLAN_NOTE}")));
}

#[test]
fn varied_clicks_that_move_the_screen_never_replan_or_step_up() {
    let r = rig("varied", clicks_then_done(12));
    let mut ep = r.episode("Sort the photos");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    let spans = r.spans();
    assert!(recoveries(&spans).is_empty());
    assert!(worker_tokens(&spans)
        .iter()
        .all(|(m, e)| (m.as_str(), e.as_str()) == ("grok-4.7", "low")));
    assert!(!spans.iter().any(|s| s.decision == "step_up"));
}

#[test]
fn an_episode_that_recovered_writes_one_lesson_and_a_clean_one_writes_none() {
    let mut r = rig(
        "lesson",
        Box::new(|n| match n {
            0..=2 => Act::ClickSave,
            3 => Act::Click(7),
            _ => Act::Done,
        }),
    );
    r.desk.still = true;
    let mut ep = r.episode("Save notes.txt in Gedit");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    let stored = lessons::load(&r.dir);
    assert_eq!(stored.len(), 1);
    let l = &stored[0];
    assert_eq!(
        (l.app.as_str(), l.outcome.as_str(), l.episode_id.as_str()),
        ("Gedit", "verified", ep.id.as_str())
    );
    assert_eq!(l.what_failed, "replan: click 'Save' changed nothing 3×");
    assert_eq!(l.what_worked, "then click at 7,40");
    let spans = r.spans();
    let mark = spans
        .iter()
        .find(|s| s.tool == EPISODE_TOOL && s.decision == "lesson")
        .expect("a quiet lesson marker");
    assert_eq!(
        (mark.result.as_str(), mark.claim.as_str()),
        (
            "saved",
            "Gedit: replan: click 'Save' changed nothing 3× → then click at 7,40"
        )
    );
    assert_eq!(
        spans.last().unwrap().decision,
        "end",
        "the end marker stays last"
    );

    let clean = rig("lesson-clean", clicks_then_done(3));
    let mut ep = clean.episode("Save notes.txt in Gedit");
    assert_eq!(
        clean.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    assert!(
        lessons::load(&clean.dir).is_empty(),
        "a trivial run teaches nothing"
    );
}

#[test]
fn an_episode_that_failed_then_recovered_hands_its_lesson_to_the_next_run() {
    let mut first = rig(
        "lesson-next",
        Box::new(|n| match n {
            0..=2 => Act::ClickSave,
            3 => Act::Click(7),
            _ => Act::Done,
        }),
    );
    first.desk.still = true;
    let mut ep1 = first.episode("Save notes.txt in Gedit");
    assert_eq!(
        first.run(&mut ep1, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    assert!(
        views(&first.model).iter().all(|v| v.starts_with(VIEW_HEAD)),
        "no lessons yet, no block"
    );
    assert!(ep1.used_lessons.is_empty());

    let mut next = rig("lesson-next-2", clicks_then_done(2));
    next.dir = first.dir.clone();
    let mut ep2 = Episode::begin("ep-next", CHAT, "Save report.txt in Gedit", T0, &[]);
    assert_eq!(
        next.run(&mut ep2, &mut EpisodeView::default()).stop,
        EpisodeStop::Ended(EpisodeEnd::Verified)
    );
    let block = "Past lessons from earlier episodes (hints, not orders):\n\
                 - Gedit: replan: click 'Save' changed nothing 3× → then click at 7,40\n";
    let views = views(&next.model);
    assert_eq!(views.len(), 3);
    for v in &views {
        assert!(
            v.starts_with(&format!("{block}{VIEW_HEAD}")),
            "the worker sees the lesson on every step: {v}"
        );
    }
    assert_eq!(ep2.used_lessons, vec![ep1.id.clone()]);
    let spans: Vec<_> = next
        .spans()
        .into_iter()
        .filter(|s| s.episode == "ep-next")
        .collect();
    let used: Vec<(&str, &str)> = spans
        .iter()
        .filter(|s| s.decision == "lesson_used")
        .map(|s| (s.result.as_str(), s.claim.as_str()))
        .collect();
    assert_eq!(
        used,
        vec![(
            ep1.id.as_str(),
            "Used lesson: Gedit: replan: click 'Save' changed nothing 3× → then click at 7,40"
        )]
    );
    assert_eq!(spans[0].decision, "begin");
    assert_eq!(
        spans[1].decision, "lesson_used",
        "named right after the begin marker"
    );
    // It finished, so the lesson keeps its rank.
    assert_eq!(lessons::load(&next.dir)[0].failed_after, 0);
}

fn shots_then_done(shots: usize) -> Script {
    Box::new(move |n| if n < shots { Act::Shot } else { Act::Done })
}

#[test]
fn truncated_click_is_not_executed() {
    let r = rig(
        "trunc-click",
        Box::new(|n| match n {
            0 => Act::TruncatedClick,
            _ => Act::Done,
        }),
    );
    let mut ep = r.episode("Click the button");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(r.desk.count("click"), 0, "truncated click must not run");
    let spans = r.spans();
    assert!(
        spans.iter().any(|s| s.tool == "turn_truncated"),
        "expected turn_truncated span, got {:?}",
        spans.iter().map(|s| s.tool.as_str()).collect::<Vec<_>>()
    );
    // The note is consumed when the next worker call is built; that call's
    // "now" user message must still carry the truncation message.
    let worker = r.model.worker_calls.lock().unwrap();
    assert!(worker.len() >= 2, "worker retries after truncation");
    let now = first_text(&worker[1], 2);
    assert!(
        now.contains("cut off at the output limit"),
        "worker saw truncation note, got: {now}"
    );
}

#[test]
fn a_screenshot_that_fails_on_one_backend_never_pauses_and_no_backend_at_all_pauses_once() {
    let one = rig("shot-one", shots_then_done(6));
    let desk = FakeDesk {
        shot_error: Some("portal Screenshot: timed out"),
        ..FakeDesk::default()
    };
    let one = Rig { desk, ..one };
    let mut ep = one.episode("Open the Settings");
    // Six failed captures in a row re-plan at the 2nd, 4th and 6th: the
    // third re-plan with nothing moved ends the episode.
    let out = one.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Unconfirmed));
    assert_eq!(
        out.reply,
        "Couldn't finish: Open the Settings — stopped after 3 re-plans without progress \
         (replan: screenshot failed 2×)"
    );
    let spans = one.spans();
    assert!(
        !spans
            .iter()
            .any(|s| s.decision == "pause" || s.decision == "park"),
        "no pause, no card"
    );

    let note = "Can't capture the screen: KWin ScreenShot2: NoAuthorized; spectacle: not installed; \
                portal Screenshot: timed out after 30 s while waiting for the desktop portal to answer the request.";
    let none = rig("shot-none", shots_then_done(6));
    let desk = FakeDesk {
        shot_error: Some(note),
        ..FakeDesk::default()
    };
    let none = Rig { desk, ..none };
    let mut ep = none.episode("Open the Settings");
    let stop = none.run(&mut ep, &mut EpisodeView::default()).stop;
    let EpisodeStop::LadderPause(step) = stop else {
        panic!("one pause: {stop:?}")
    };
    assert_eq!(
        step.reason,
        format!("action_loop: {note}"),
        "the pause names every backend's error"
    );
    let pauses = none
        .spans()
        .iter()
        .filter(|s| s.tool == crate::harness::RECOVERY_TOOL && s.decision == "pause")
        .count();
    assert_eq!(pauses, 1);
}

/// Clicks that landed on the Delete button's point.
fn delete_clicks(r: &Rig) -> usize {
    r.desk
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, args)| name == "click" && args["x"] == json!(900))
        .count()
}

/// A stuck episode ends fail-closed: the card still waiting is withdrawn
/// and denied with a span, and the Delete never runs.
#[test]
fn a_stuck_episode_denies_its_waiting_card_and_never_runs_it() {
    let mut r = rig(
        "stuck-park",
        Box::new(|n| match n {
            0 => Act::HardClick,
            n => Act::Click(n as u32),
        }),
    );
    r.desk.still = true;
    let mut ep = r.episode("Reply to the thread");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Unconfirmed));
    assert_eq!(
        out.reply,
        "Couldn't finish: Reply to the thread — stopped after 3 re-plans without progress \
         (no_progress: 5 steps in a row changed nothing)"
    );
    assert_eq!(
        r.parks.withdrawn.lock().unwrap().clone(),
        vec![format!("{PARK_PREFIX}{}-1", ep.id)]
    );
    let spans = r.spans();
    let denied: Vec<_> = spans
        .iter()
        .filter(|s| s.result == "ended: no progress — fail-closed Deny")
        .map(|s| (s.tool.as_str(), s.approval_class.as_str()))
        .collect();
    assert_eq!(denied, vec![("click", "delete")]);
    assert_eq!(delete_clicks(&r), 0, "the Delete never ran");
    assert_eq!(r.desk.count("click"), 15, "15 still clicks, then the end");
    assert!(ep.parks.is_empty());
    assert_eq!(spans.last().unwrap().result, "unconfirmed");
}

/// The next turn's loop settles an approved card. A Halt in between (the
/// driver reads the stamp; the new turn's own halt check started after it)
/// or a locked screen must not let it run.
#[test]
fn an_approved_park_does_not_run_once_the_desktop_is_halted_or_locked() {
    for (label, lock, why) in [
        (
            "park-halted",
            false,
            "Desktop control was halted (Ctrl+Alt+H). Open Loadout again to use the screen.",
        ),
        (
            "park-locked",
            true,
            "The lock screen is up. Unlock this computer, then try again.",
        ),
    ] {
        let r = rig(
            label,
            Box::new(|n| if n == 0 { Act::HardClick } else { Act::Done }),
        );
        let mut ep = r.episode("Reply to the thread");
        let mut view = EpisodeView::default();
        assert_eq!(r.run(&mut ep, &mut view).stop, EpisodeStop::Waiting);
        r.parks.answer_all(true);
        if lock {
            r.desk.lock.store(true, Ordering::SeqCst);
        } else {
            r.desk.stamped.store(true, Ordering::SeqCst);
        }
        r.run(&mut ep, &mut view);
        assert_eq!(delete_clicks(&r), 0, "{label}: the approved Delete ran");
        let spans = r.spans();
        assert_eq!(
            spans.iter().filter(|s| s.decision == "approve").count(),
            0,
            "{label}"
        );
        let denied: Vec<(&str, &str, &str)> = spans
            .iter()
            .filter(|s| s.decision == "deny")
            .map(|s| {
                (
                    s.tool.as_str(),
                    s.approval_class.as_str(),
                    s.result.as_str(),
                )
            })
            .collect();
        assert_eq!(denied, vec![("click", "delete", why)], "{label}");
        assert!(ep.parks.is_empty(), "{label}: the card is spent");
    }
}

#[test]
fn a_hard_card_names_the_control_a_click_lands_on_and_the_command_typed() {
    let mut r = rig(
        "card-text",
        Box::new(|n| match n {
            0 => Act::BareClick,
            1 => Act::TypeText("rm -rf ~/Documents\n"),
            _ => Act::Done,
        }),
    );
    r.desk.hints = true;
    let mut ep = r.episode("Tidy up and reply");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Waiting);
    let cards: Vec<(String, String, String)> = r
        .parks
        .posted
        .lock()
        .unwrap()
        .iter()
        .map(|p| (p.tool.clone(), p.class.clone(), p.action.clone()))
        .collect();
    assert_eq!(
        cards,
        vec![(
            "click".to_string(),
            "delete".to_string(),
            "Loadout wants to click Delete in Mail".to_string()
        )]
    );
    assert_eq!(
        out.reply,
        format!("All set.\n\n{WAITING_ON_YOU}\u{201c}Loadout wants to click Delete in Mail\u{201d}. Approve its card and I'll run it once and go on.")
    );
    // The spans keep the redacted args only: no hint.
    let parked: Vec<String> = r
        .spans()
        .into_iter()
        .filter(|s| s.decision == "park")
        .map(|s| s.args_redacted)
        .collect();
    assert_eq!(parked, vec![r#"{"x":900,"y":40}"#]);
    // The Delete click parked first; nothing ran while Waiting.
    assert!(r.desk.count("click") == 0);
}

#[test]
fn a_soft_ask_for_typing_says_how_much_goes_into_which_window() {
    let mut r = rig(
        "ask-text",
        Box::new(|n| {
            if n == 0 {
                Act::TypeText("echo hello\n")
            } else {
                Act::Done
            }
        }),
    );
    r.desk.hints = true;
    r.mode = PermMode::Ask;
    let mut ep = r.episode("Say hello in the terminal");
    r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(
        *r.asks.lock().unwrap(),
        vec![(
            "type".to_string(),
            "type 11 chars into Terminal and press Enter".to_string()
        )]
    );
    assert_eq!(r.desk.count("type"), 0, "nobody answered: it did not run");
}

/// Pause is not Stop: the loop returns before the next step, and the
/// episode, its goal and its waiting card are all still there for the next
/// message.
#[test]
fn pause_returns_before_the_next_step_and_keeps_the_episode_its_goal_and_its_cards() {
    let mut r = rig(
        "pause",
        Box::new(|n| match n {
            0 => Act::HardClick,
            1..=3 => Act::Click(n as u32),
            _ => Act::Done,
        }),
    );
    // Pause lands while the third worker call is thinking.
    r.model.pause_at = Some((2, Arc::clone(&r.pause)));
    let mut ep = r.episode("Reply to the thread");
    let mut view = EpisodeView::default();
    let out = r.run(&mut ep, &mut view);
    assert_eq!((out.stop, out.reply.as_str()), (EpisodeStop::Waiting, ""));
    assert_eq!(r.desk.count("click"), 1, "the step it proposed did not run");
    assert_eq!(ep.ended, None);
    assert_eq!(ep.parks.len(), 1, "the card still waits");
    assert!(r.parks.withdrawn.lock().unwrap().is_empty());
    assert!(!r.pause.load(Ordering::SeqCst), "the pause is spent");
    let markers = |r: &Rig| -> Vec<(String, String)> {
        r.spans()
            .into_iter()
            .filter(|s| s.tool == EPISODE_TOOL && matches!(s.decision.as_str(), "begin" | "end"))
            .map(|s| (s.decision, s.result))
            .collect()
    };
    assert_eq!(markers(&r), vec![("begin".to_string(), "open".to_string())]);
    // The next message: the card is approved and the same goal goes on.
    r.parks.answer_all(true);
    let out = r.run(&mut ep, &mut view);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(deletes(&r), 1);
    assert_eq!(
        markers(&r),
        vec![
            ("begin".to_string(), "open".to_string()),
            ("end".to_string(), "verified".to_string())
        ]
    );
    assert!(r.spans().iter().all(|s| s.goal_step != "Continue"));
}

/// The card is on screen while the reply is still being written. An Allow
/// that lands during the worker's last call (the one that only says it is
/// done) is acted on before the turn returns, not left for the next message.
#[test]
fn an_allow_given_during_the_workers_last_call_runs_the_step_in_that_turn() {
    let mut r = rig(
        "allow-last-call",
        Box::new(|n| if n == 0 { Act::HardClick } else { Act::Done }),
    );
    r.model.answer_at = Some((1, Arc::clone(&r.parks), true));
    let mut ep = r.episode("Reply to the thread");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(deletes(&r), 1, "the allowed Delete ran once");
    assert!(ep.parks.is_empty());
    let decided: Vec<(String, String)> = r
        .spans()
        .into_iter()
        .filter(|s| s.tool == "click")
        .map(|s| (s.decision, s.goal_step))
        .collect();
    let goal = "Reply to the thread".to_string();
    assert_eq!(
        decided,
        vec![
            ("park".to_string(), goal.clone()),
            ("approve".to_string(), goal)
        ]
    );
}

/// A Deny that lands during the last call settles there too, and the worker
/// is asked again with the step refused.
#[test]
fn a_deny_given_during_the_workers_last_call_settles_in_that_turn() {
    let mut r = rig(
        "deny-last-call",
        Box::new(|n| if n == 0 { Act::HardClick } else { Act::Done }),
    );
    r.model.answer_at = Some((1, Arc::clone(&r.parks), false));
    let mut ep = r.episode("Reply to the thread");
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(deletes(&r), 0);
    assert!(ep.parks.is_empty());
    assert_eq!(r.model.worker_calls.lock().unwrap().len(), 3);
}

/// An Allow nobody acted on for longer than the approval TTL was given for a
/// screen that is long gone: the step is refused, not run with whatever
/// message comes next.
#[test]
fn an_allow_older_than_the_approval_ttl_is_refused_not_run() {
    let r = rig(
        "stale-allow",
        Box::new(|n| if n == 0 { Act::HardClick } else { Act::Done }),
    );
    let mut ep = r.episode("Reply to the thread");
    let mut view = EpisodeView::default();
    assert_eq!(r.run(&mut ep, &mut view).stop, EpisodeStop::Waiting);
    r.parks.answer_all(true);
    *r.parks.answered_ago.lock().unwrap() = Some(std::time::Duration::from_secs(300));
    r.run(&mut ep, &mut view);
    assert_eq!(deletes(&r), 0, "a stale Allow ran");
    let denied: Vec<String> = r
        .spans()
        .into_iter()
        .filter(|s| s.decision == "deny")
        .map(|s| s.result)
        .collect();
    assert_eq!(
        denied,
        vec!["your OK was given more than 300s ago — not run".to_string()]
    );
    assert!(ep.parks.is_empty(), "the card is spent");
    // One second younger still runs.
    let r = rig(
        "fresh-allow",
        Box::new(|n| if n == 0 { Act::HardClick } else { Act::Done }),
    );
    let mut ep = r.episode("Reply to the thread");
    let mut view = EpisodeView::default();
    assert_eq!(r.run(&mut ep, &mut view).stop, EpisodeStop::Waiting);
    r.parks.answer_all(true);
    *r.parks.answered_ago.lock().unwrap() = Some(std::time::Duration::from_secs(299));
    r.run(&mut ep, &mut view);
    assert_eq!(deletes(&r), 1);
}

/// The park files say when a card was answered: the answer file's age.
#[test]
fn the_park_files_tell_how_long_ago_a_card_was_answered() {
    let dir = crate::harness::test_dir("episode-answer-age");
    let parks = FileParks(&dir);
    let id = format!("{PARK_PREFIX}ep-1-3");
    assert!(parks.post(&ParkRequest {
        id: id.clone(),
        path: "E".into(),
        tool: "click".into(),
        action: "Loadout wants to click Delete in Mail".into(),
        class: "delete".into(),
        ts_ms: T0,
    }));
    assert_eq!(parks.answer_age(&id), None, "no answer yet");
    crate::harness::answer_park(&dir, &id, true).unwrap();
    let answer = crate::harness::park_dir(&dir).join(format!("{id}.answer"));
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    std::fs::File::options()
        .write(true)
        .open(&answer)
        .unwrap()
        .set_modified(then)
        .unwrap();
    let age = parks.answer_age(&id).expect("an age").as_secs();
    assert!((600..660).contains(&age), "{age}");
    assert_eq!(parks.answer(&id), Some(true));
    assert_eq!(parks.answer_age(&id), None, "taken");
    let _ = std::fs::remove_dir_all(dir);
}

/// A parked step's later spans (still waiting past the TTL, then run or
/// refused) carry the number of the step that parked, which its card is
/// named after, not the step the episode has reached since.
#[test]
fn a_parked_steps_later_spans_carry_its_own_step_number() {
    let r = delete_parked_past_ttl("park-step-number");
    let mut ep = r.episode("Reply to the thread");
    assert_eq!(
        r.run(&mut ep, &mut EpisodeView::default()).stop,
        EpisodeStop::Waiting
    );
    r.parks.answer_all(true);
    r.run(&mut ep, &mut EpisodeView::default());
    let own: Vec<(String, String)> = r
        .spans()
        .into_iter()
        .filter(|s| s.approval_class == "delete")
        .map(|s| (s.decision, s.claim))
        .collect();
    let step = "episode step 8".to_string();
    assert_eq!(
        own,
        vec![
            ("park".to_string(), step.clone()),
            ("deny".to_string(), step.clone()),
            ("approve".to_string(), step),
        ]
    );
}

#[test]
fn ended_episode_carries_chat_recap_into_next_episode_worker_input() {
    let r = rig("chat-recap", Box::new(|_| Act::Done));
    let mut ep = Episode::begin("ep-recap", CHAT, "and you still aren't", T0, &[]);
    ep.chat_recap = "[Conversation recap]\nGoal/Card: 167 MB of old installers in Downloads\n- User: and you still aren't".into();
    let out = r.run(&mut ep, &mut EpisodeView::default());
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    let calls = r.model.worker_calls.lock().unwrap();
    let step_prompt = first_text(&calls[0], 2);
    assert!(
        step_prompt.contains("167 MB of old installers in Downloads"),
        "{step_prompt}"
    );
}
