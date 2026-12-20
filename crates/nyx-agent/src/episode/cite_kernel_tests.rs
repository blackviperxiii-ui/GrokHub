//! Kernel path for citation re-asks and a cited met requirement.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::client::{
    ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest, StreamEvent,
    TurnOutput, Usage,
};
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::harness::{read_spans, VERIFY_TOOL};
use crate::run::{HaltCheck, SteerQueue};
use crate::tools::{DesktopOps, ToolOutput};
use crate::CancelToken;

const CHAT: &str = "chat-cite";
const T0: u64 = 1_800_000_000_000;
const BAD: &str = r#"{"requirements":[{"id":"r1","status":"met","evidence":[]}],"reason":""}"#;
const GOOD: &str = r#"{"requirements":[{"id":"r1","status":"met","evidence":["e1"]}],"reason":""}"#;

struct CiteModel {
    judge_replies: Vec<&'static str>,
    worker_calls: Mutex<usize>,
    judge_calls: Mutex<usize>,
}

impl ModelClient for CiteModel {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let system = match req.input.first() {
            Some(InputItem::Message { content, .. }) => match content.first() {
                Some(ContentPart::InputText(t)) => t.as_str(),
                _ => "",
            },
            _ => "",
        };
        let usage = Usage {
            input_tokens: 10,
            output_tokens: 4,
            reasoning_tokens: 0,
            cost_in_usd_ticks: 1,
            cached_tokens: 0,
        };
        if system == (*JUDGE_SYSTEM) {
            let n = {
                let mut calls = self.judge_calls.lock().unwrap();
                let n = *calls;
                *calls += 1;
                n
            };
            let text = self
                .judge_replies
                .get(n)
                .copied()
                .unwrap_or(self.judge_replies.last().copied().unwrap_or("VERIFY_OK"));
            return Ok(TurnOutput {
                text: text.into(),
                usage,
                ..Default::default()
            });
        }
        let n = {
            let mut calls = self.worker_calls.lock().unwrap();
            let n = *calls;
            *calls += 1;
            n
        };
        if n == 0 {
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: "c0-click".into(),
                    name: "click".into(),
                    arguments: json!({"x": 5, "y": 40}).to_string(),
                }],
                usage,
                ..Default::default()
            });
        }
        if n == 1 {
            return Ok(TurnOutput {
                text: "All set.\nGOAL_COMPLETE".into(),
                usage,
                ..Default::default()
            });
        }
        Ok(TurnOutput {
            text: "Which network should I pick?".into(),
            usage,
            ..Default::default()
        })
    }
}

struct CiteDesk {
    n: AtomicU64,
}

impl DesktopOps for CiteDesk {
    fn halted(&self) -> bool {
        false
    }

    fn locked(&self) -> bool {
        false
    }

    fn call(&self, name: &str, _args: &Value) -> ToolOutput {
        let n = self.n.fetch_add(1, Ordering::SeqCst);
        if name == "screenshot" {
            return ToolOutput {
                text: "windows: Settings, Terminal".into(),
                image_data_url: Some(format!("data:image/png;base64,FRAME{n}")),
                failed: false,
                mcp_app: None,
                ..Default::default()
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

fn run_cite(
    label: &str,
    replies: Vec<&'static str>,
) -> (EpisodeOut, Vec<crate::harness::Span>, usize) {
    let dir = crate::harness::test_dir(&format!("episode-{label}"));
    let model = CiteModel {
        judge_replies: replies,
        worker_calls: Mutex::new(0),
        judge_calls: Mutex::new(0),
    };
    let desk = CiteDesk {
        n: AtomicU64::new(0),
    };
    let clock = AtomicU64::new(T0);
    let now = || clock.load(Ordering::SeqCst);
    let halt_flag = Arc::new(AtomicBool::new(false));
    let halt = Halt(Arc::clone(&halt_flag));
    let cancel = CancelToken::new();
    let pause = AtomicBool::new(false);
    let steer = SteerQueue::new();
    let k = KernelIn {
        client: &model,
        provider: crate::route::PROVIDER_XAI,
        model: "grok-4.7",
        effort: None,
        system: "cabin rules",
        workspace: &dir,
        config_dir: &dir,
        gate: Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: true,
        },
        access: crate::harness::AccessMode::Supervised,
        desktop: &desk,
        permits: &ClosedPermits,
        halt: &halt,
        cancel: &cancel,
        pause: &pause,
        steer: &steer,
        clock: &now,
        held: &[],
        perms: None,
    };
    let mut ep = Episode::begin("ep-cite", CHAT, "Turn on Wi-Fi in Settings", T0, &[]);
    let out = run_episode(&k, &mut ep, &mut EpisodeView::default(), &mut |_| {});
    let spans = read_spans(&dir, CHAT).unwrap();
    let judges = *model.judge_calls.lock().unwrap();
    (out, spans, judges)
}

#[test]
fn kernel_reasks_twice_then_rejects_a_missing_citation() {
    let (out, spans, judges) = run_cite("cite-reject", vec![BAD, BAD, BAD]);
    assert_eq!(out.stop, EpisodeStop::Waiting);
    assert_eq!(judges, 3, "first reply plus two re-asks");
    let check = spans.iter().find(|s| s.tool == VERIFY_TOOL).unwrap();
    assert_eq!(check.result, "fail");
    assert!(
        check.claim.contains("r1 met with no citation"),
        "{}",
        check.claim
    );
}

#[test]
fn kernel_accepts_a_met_requirement_with_eligible_evidence() {
    let (out, spans, judges) = run_cite("cite-ok", vec![GOOD]);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert_eq!(judges, 1);
    let check = spans.iter().find(|s| s.tool == VERIFY_TOOL).unwrap();
    assert_eq!(check.result, "pass");
    assert!(check.claim.starts_with("VERIFY_OK"), "{}", check.claim);
    assert!(check.claim.contains("r1:met:e1"), "{}", check.claim);
}
