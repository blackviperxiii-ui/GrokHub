//! VerifyGate sees a used skill's `## Verification` text.

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::client::{
    ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest, StreamEvent,
    TurnOutput, Usage,
};
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::run::{HaltCheck, SteerQueue};
use crate::tools::{DesktopOps, ToolOutput};
use crate::CancelToken;

const CHAT: &str = "chat-verify-skill";
const T0: u64 = 1_800_000_000_000;
const GOOD: &str = r#"{"requirements":[{"id":"r1","status":"met","evidence":["e1"]}],"reason":""}"#;
const CHECK: &str = "The Wi-Fi toggle is On.";

struct SkillModel {
    worker_calls: Mutex<usize>,
    checker_goal: Mutex<String>,
    use_skill: bool,
}

impl ModelClient for SkillModel {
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
            if let Some(InputItem::Message { content, .. }) = req.input.get(1) {
                if let Some(ContentPart::InputText(t)) = content.first() {
                    *self.checker_goal.lock().unwrap() = t.clone();
                }
            }
            return Ok(TurnOutput {
                text: GOOD.into(),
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
        if self.use_skill && n == 0 {
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: "c0-skill".into(),
                    name: "skill".into(),
                    arguments: json!({"name": "wifi-check"}).to_string(),
                }],
                usage,
                ..Default::default()
            });
        }
        let click_at = if self.use_skill { 1 } else { 0 };
        if n == click_at {
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: "c1-click".into(),
                    name: "click".into(),
                    arguments: json!({"x": 5, "y": 40}).to_string(),
                }],
                usage,
                ..Default::default()
            });
        }
        Ok(TurnOutput {
            text: "All set.\nGOAL_COMPLETE".into(),
            usage,
            ..Default::default()
        })
    }
}

struct VerifyDesk {
    n: AtomicU64,
}

impl DesktopOps for VerifyDesk {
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

fn write_skill(workspace: &std::path::Path) {
    let dir = workspace.join(".grok/skills/wifi-check");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: wifi-check\ndescription: toggle wifi\n---\nTurn it on.\n\n## Verification\nThe Wi-Fi toggle is On.\n",
    )
    .unwrap();
    crate::skills::invalidate_discover_cache();
}

fn run_verify(label: &str, use_skill: bool) -> (EpisodeOut, String) {
    let dir = crate::harness::test_dir(&format!("episode-{label}"));
    fs::create_dir_all(dir.join(".git")).unwrap();
    write_skill(&dir);
    let model = SkillModel {
        worker_calls: Mutex::new(0),
        checker_goal: Mutex::new(String::new()),
        use_skill,
    };
    let desk = VerifyDesk {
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
    let mut ep = Episode::begin("ep-verify", CHAT, "Turn on Wi-Fi in Settings", T0, &[]);
    let out = run_episode(&k, &mut ep, &mut EpisodeView::default(), &mut |_| {});
    let goal = model.checker_goal.lock().unwrap().clone();
    (out, goal)
}

#[test]
fn verify_gate_goal_includes_a_used_skill_verification_section() {
    let (out, goal) = run_verify("verify-skill", true);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert!(
        goal.contains("How to check:\nThe Wi-Fi toggle is On."),
        "{goal}"
    );
    assert!(goal.contains("Goal:\nTurn on Wi-Fi in Settings"), "{goal}");
}

#[test]
fn verify_gate_goal_omits_how_to_check_when_no_skill_was_used() {
    let (out, goal) = run_verify("verify-noskill", false);
    assert_eq!(out.stop, EpisodeStop::Ended(EpisodeEnd::Verified));
    assert!(!goal.contains("How to check"), "{goal}");
    assert!(!goal.contains(CHECK), "{goal}");
}
