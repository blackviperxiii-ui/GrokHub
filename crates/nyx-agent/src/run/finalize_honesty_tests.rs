use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use nyx_core::chips::{build_quick_chips, ChipInput, ChipMemory, ChipSignals};

use super::super::{
    run_loop, EndCause, HaltCheck, LoopEvent, LoopIn, LoopOut, SteerQueue, StopReason,
};
use super::{ALL_FAILED_RETRY_NOTE, PARAPHRASE_RETRY_NOTE};
use crate::gate::{Gate, PermAnswer, PermMode, PermitWait, Waited};
use crate::{
    CancelToken, ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest,
    StreamEvent, TurnOutput, Usage,
};

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

struct AllowPermits;
impl PermitWait for AllowPermits {
    fn wait(&self, _call_id: &str, _cancel: &CancelToken, _halted: &dyn Fn() -> bool) -> Waited {
        Waited::Answer(PermAnswer::Allow)
    }
}

struct ScriptTurn {
    text: String,
    calls: Vec<FunctionCall>,
}

struct ScriptClient {
    turns: Mutex<VecDeque<ScriptTurn>>,
    seen: Mutex<Vec<Vec<InputItem>>>,
}

impl ScriptClient {
    fn new(turns: Vec<ScriptTurn>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen_count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn seen_texts(&self, idx: usize) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen[idx]
            .iter()
            .filter_map(|item| match item {
                InputItem::Message { role, content } if role == "user" => {
                    content.iter().find_map(|p| match p {
                        ContentPart::InputText(t) => Some(t.clone()),
                        _ => None,
                    })
                }
                _ => None,
            })
            .collect()
    }
}

impl ModelClient for ScriptClient {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let step_mark = crate::route::live::StepOnDeviceScope::enter_local_client();
        self.seen.lock().unwrap().push(req.input.clone());
        let next = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScriptTurn {
                text: String::new(),
                calls: Vec::new(),
            });
        if !next.text.is_empty() {
            sink(StreamEvent::TextDelta(next.text.clone()));
        }
        step_mark.keep();
        Ok(TurnOutput {
            text: next.text,
            reasoning: String::new(),
            reasoning_source: None,
            reasoning_items: Vec::new(),
            calls: next.calls,
            usage: Usage::default(),
            truncated: false,
            truncate_reason: None,
            sources: Vec::new(),
            hosted: crate::client::HostedUsage::default(),
            search_meta: None,
        })
    }
}

fn call(id: &str, name: &str, arguments: &str) -> FunctionCall {
    FunctionCall {
        call_id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn msg(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn temp_ws(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nyx-honesty-{label}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn visible_reply(events: &[LoopEvent]) -> String {
    let mut shown = String::new();
    let mut mark = 0usize;
    let mut saw_tool = false;
    for ev in events {
        match ev {
            LoopEvent::Text(t) => {
                if saw_tool {
                    mark = shown.len();
                    saw_tool = false;
                }
                shown.push_str(t);
            }
            LoopEvent::DraftDropped => shown.truncate(mark),
            LoopEvent::TextReplace { text, .. } => {
                shown.truncate(mark);
                shown.push_str(text);
            }
            LoopEvent::Tool { status, .. } if status != "in_progress" => {
                saw_tool = true;
            }
            _ => {}
        }
    }
    shown
}

fn run_turn(
    client: &ScriptClient,
    ws: &std::path::Path,
    conv: &str,
    system: &str,
    user_text: &str,
) -> (LoopOut, Vec<LoopEvent>) {
    let _on_device = crate::route::live::StepOnDeviceScope::preserve();
    let mut history = vec![msg("user", user_text)];
    let mut events = Vec::new();
    let cancel = CancelToken::new();
    let steer = SteerQueue::new();
    let halt = NoHalt;
    let permits = AllowPermits;
    let out = run_loop(
        &LoopIn {
            client,
            workspace: ws,
            model: "test-local-model",
            effort: None,
            system,
            conversation_id: conv,
            max_turns: 10,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &halt,
            gate: Gate {
                mode: PermMode::Auto,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: &permits,
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: crate::plan_run::PlanRunCtx::default(),
        },
        &mut history,
        user_text,
        None,
        &mut |ev| events.push(ev),
    );
    (out, events)
}

/// The last tool row counts as failed and the chips offer "Fix the failed step".
fn assert_fix_failed_step_chip(events: &[LoopEvent], prompt: &str, shown: String) {
    let last_tool = events
        .iter()
        .rev()
        .find_map(|e| match e {
            LoopEvent::Tool {
                name,
                status,
                detail,
                ..
            } if status != "in_progress" => Some((name.as_str(), status.as_str(), detail.as_str())),
            _ => None,
        })
        .expect("expected completed/failed tool event");
    let tool_failed =
        nyx_core::turn_timeline::tool_row_failed(last_tool.0, last_tool.1, last_tool.2);
    assert!(
        tool_failed,
        "last tool row must count as failed: {last_tool:?}"
    );

    let chat = vec![
        ("user".to_string(), prompt.to_string()),
        ("assistant".to_string(), shown),
    ];
    let memory = ChipMemory::default();
    let chips = build_quick_chips(ChipInput {
        chat: &chat,
        draft: "",
        ai_ready: true,
        mode: "chat",
        thread_title: "",
        usage_messages: 2,
        memory: &memory,
        dismissed: &[],
        reply_chips: &[],
        last_failed: false,
        last_truncated: false,
        last_tool_failed: tool_failed,
        hour: 12,
        now_ms: 0,
        max: 6,
        other_threads: &[],
        excluded_dedup_keys: None,
        first_run: false,
        last_slash: "",
        last_surface: "",
        last_project: "",
        skill_count: 0,
        session_mode: "chat",
        signals: ChipSignals::default(),
        extra: &[],
        can_show: |_| true,
    });
    assert!(
        chips.iter().any(|c| c.label == "Fix the failed step"),
        "expected Fix the failed step chip, got: {:?}",
        chips.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
}

#[test]
fn demon_skull_all_four_tools_failed_paraphrase_and_memory_claim_is_replaced() {
    let dir = temp_ws("demon-skull-4fail");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let conv = "honesty-demon-skull";
    let prompt =
        "generate me a detailed 3d printable model of a demon skull using black and red pla";
    let system = "It runs Windows, and the shell tool is Windows PowerShell. \
        What you have learned about them. Use it. Do not recite it. \
        Windows Updates and System File Checker troubleshooting notes.";
    let bad_reply = "I see what you've laid out regarding your environment. \
        You prefer PowerShell's HOST_CMD, Windows Updates and System File Checker. \
        I have logged these preferences and system details.";

    let client = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![
                call("c1", "read_file", r#"{"target_file":"missing-1.stl"}"#),
                call("c2", "read_file", r#"{"target_file":"missing-2.stl"}"#),
                call("c3", "read_file", r#"{"target_file":"missing-3.stl"}"#),
                call("c4", "read_file", r#"{"target_file":"missing-4.stl"}"#),
            ],
        },
        ScriptTurn {
            text: bad_reply.into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: bad_reply.into(),
            calls: Vec::new(),
        },
    ]);

    let (out, events) = run_turn(&client, &dir, conv, system, prompt);
    assert_eq!(out.stop, StopReason::EndTurn);
    assert_eq!(out.cause, EndCause::Finished);
    assert!(out.completion_failed);
    assert!(events.iter().any(|e| matches!(e, LoopEvent::DraftDropped)));

    let shown = visible_reply(&events);
    assert!(
        shown.contains("All 4 steps I tried") && shown.contains("demon skull"),
        "expected plain failure reply, got: {shown:?}"
    );
    assert!(!shown.contains("laid out regarding"));
    assert!(!shown.contains("HOST_CMD"));
    assert!(!shown.contains("logged these preferences"));

    assert_fix_failed_step_chip(&events, prompt, shown);

    crate::voice_session::forget(conv);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn all_failed_unrelated_reply_retries_and_keeps_honest_retry_or_replaces() {
    let dir = temp_ws("all-failed-unrelated");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));

    // Case A: Retry admits failure -> keep honest retry reply.
    let client_a = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![call("c1", "read_file", r#"{"target_file":"nope.stl"}"#)],
        },
        ScriptTurn {
            text: "Everything is sunny outside today!".into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: "The step failed because nope.stl does not exist.".into(),
            calls: Vec::new(),
        },
    ]);
    let (out_a, events_a) = run_turn(&client_a, &dir, "honesty-af-a", "", "inspect nope.stl");
    assert_eq!(out_a.stop, StopReason::EndTurn);
    assert!(!out_a.completion_failed);
    let shown_a = visible_reply(&events_a);
    assert!(shown_a.contains("The step failed because nope.stl does not exist."));
    assert!(!shown_a.contains("sunny outside"));

    // Case B: Retry stays unrelated -> replace with plain failure line.
    let client_b = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![call("c1", "read_file", r#"{"target_file":"nope.stl"}"#)],
        },
        ScriptTurn {
            text: "Everything is sunny outside today!".into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: "Still sunny outside today!".into(),
            calls: Vec::new(),
        },
    ]);
    let (out_b, events_b) = run_turn(&client_b, &dir, "honesty-af-b", "", "inspect nope.stl");
    assert_eq!(out_b.stop, StopReason::EndTurn);
    assert!(out_b.completion_failed);
    let shown_b = visible_reply(&events_b);
    assert!(shown_b.contains("The step I tried") && shown_b.contains("failed"));
    assert!(!shown_b.contains("sunny outside"));

    crate::voice_session::forget("honesty-af-a");
    crate::voice_session::forget("honesty-af-b");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn partial_tool_failure_with_later_success_is_not_replaced() {
    let dir = temp_ws("partial-failure");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    std::fs::write(dir.join("ok.txt"), "hello world").unwrap();

    let client = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![
                call("c1", "read_file", r#"{"target_file":"missing-a.txt"}"#),
                call("c2", "read_file", r#"{"target_file":"missing-b.txt"}"#),
                call("c3", "read_file", r#"{"target_file":"ok.txt"}"#),
            ],
        },
        ScriptTurn {
            text: "Found hello world in ok.txt.".into(),
            calls: Vec::new(),
        },
    ]);
    let (out, events) = run_turn(&client, &dir, "honesty-partial", "", "check ok.txt");
    assert_eq!(out.stop, StopReason::EndTurn);
    assert!(
        events.iter().any(|e| matches!(
            e,
            LoopEvent::Tool { name, status, .. } if name == "read_file" && status == "completed"
        )),
        "expected ok.txt read_file call to succeed: {events:?}"
    );
    assert!(!out.completion_failed);
    assert_eq!(client.seen_count(), 2, "must not retry on partial failure");
    assert!(!events.iter().any(|e| matches!(e, LoopEvent::DraftDropped)));
    assert_eq!(visible_reply(&events), "Found hello world in ok.txt.");

    crate::voice_session::forget("honesty-partial");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn paraphrase_on_zero_tool_turn_retries_once_then_keeps_or_replaces() {
    let dir = temp_ws("paraphrase-zero-tool");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let system = "It runs Windows, and the shell tool is Windows PowerShell. \
        Windows Updates and System File Checker notes.";
    let echo = "I see what you've laid out regarding your environment. \
        You prefer Windows PowerShell, Windows Updates and System File Checker.";
    let prompt = "Tell me a fun idea for a desk organizer to print in red PLA";

    // Case A: Retry answers the user (briefly mentioning Windows) -> kept.
    let client_a = ScriptClient::new(vec![
        ScriptTurn {
            text: echo.into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: "On your Windows setup you could print a modular hex desk organizer in red PLA."
                .into(),
            calls: Vec::new(),
        },
    ]);
    let (out_a, events_a) = run_turn(&client_a, &dir, "honesty-para-a", system, prompt);
    assert_eq!(out_a.stop, StopReason::EndTurn);
    assert!(!out_a.completion_failed);
    assert_eq!(client_a.seen_count(), 2);
    assert!(client_a
        .seen_texts(1)
        .iter()
        .any(|t| t.contains(PARAPHRASE_RETRY_NOTE)));
    assert!(visible_reply(&events_a).contains("modular hex desk organizer"));

    // Case B: Retry still paraphrases -> replaced with plain fallback.
    let client_b = ScriptClient::new(vec![
        ScriptTurn {
            text: echo.into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: echo.into(),
            calls: Vec::new(),
        },
    ]);
    let (out_b, events_b) = run_turn(&client_b, &dir, "honesty-para-b", system, prompt);
    assert_eq!(out_b.stop, StopReason::EndTurn);
    assert!(out_b.completion_failed);
    let shown_b = visible_reply(&events_b);
    assert!(!shown_b.contains("laid out regarding"));
    assert!(shown_b.contains("couldn't put together a direct answer"));

    crate::voice_session::forget("honesty-para-a");
    crate::voice_session::forget("honesty-para-b");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn memory_claim_without_write_strips_sentence_and_with_remember_keeps_it() {
    let dir = temp_ws("memory-claim");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));

    // Without remember: retries once, then strips only the claiming sentence.
    let bad = "The bracket STL is ready. I have logged these preferences and system details.";
    let client_no = ScriptClient::new(vec![
        ScriptTurn {
            text: bad.into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: bad.into(),
            calls: Vec::new(),
        },
    ]);
    let (out_no, events_no) = run_turn(&client_no, &dir, "honesty-mem-no", "", "status?");
    assert_eq!(out_no.stop, StopReason::EndTurn);
    assert_eq!(client_no.seen_count(), 2);
    assert_eq!(visible_reply(&events_no), "The bracket STL is ready.");

    // With successful remember call: claim stays without retry.
    let client_ok = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![call(
                "r1",
                "remember",
                r#"{"content":"Prefers black and red PLA for skulls","aspect_type":"preference"}"#,
            )],
        },
        ScriptTurn {
            text: "I have logged these preferences.".into(),
            calls: Vec::new(),
        },
    ]);
    let (out_ok, events_ok) = run_turn(&client_ok, &dir, "honesty-mem-ok", "", "remember my PLA");
    assert_eq!(out_ok.stop, StopReason::EndTurn);
    let remember_ok = events_ok.iter().any(|e| {
        matches!(e, LoopEvent::Tool { name, status, .. } if name == "remember" && status == "completed")
    });
    assert!(
        remember_ok,
        "expected remember tool call to complete: {events_ok:?}"
    );
    assert_eq!(
        client_ok.seen_count(),
        2,
        "must not retry when remember succeeded"
    );
    assert_eq!(
        visible_reply(&events_ok),
        "I have logged these preferences."
    );

    // With failed remember call: claim must be caught and dropped/replaced.
    let client_fail = ScriptClient::new(vec![
        ScriptTurn {
            text: String::new(),
            calls: vec![call("r2", "remember", r#"{}"#)],
        },
        ScriptTurn {
            text: "I have logged these preferences.".into(),
            calls: Vec::new(),
        },
        ScriptTurn {
            text: "I have logged these preferences.".into(),
            calls: Vec::new(),
        },
    ]);
    let (_out_fail, events_fail) =
        run_turn(&client_fail, &dir, "honesty-mem-fail", "", "save that");
    let shown_fail = visible_reply(&events_fail);
    assert!(
        !shown_fail.contains("I have logged these preferences."),
        "failed remember must not keep memory claim: {shown_fail:?}"
    );

    crate::voice_session::forget("honesty-mem-no");
    crate::voice_session::forget("honesty-mem-ok");
    crate::voice_session::forget("honesty-mem-fail");
    let _ = std::fs::remove_dir_all(dir);
}

fn says(text: &str) -> ScriptTurn {
    ScriptTurn {
        text: text.into(),
        calls: Vec::new(),
    }
}

fn calls(id: &str, name: &str, arguments: &str) -> ScriptTurn {
    ScriptTurn {
        text: String::new(),
        calls: vec![call(id, name, arguments)],
    }
}

#[test]
fn recalled_preferences_are_kept_without_retry() {
    let dir = temp_ws("recall");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let system = "What you have learned about them. They prefer concise responses, \
        dark themes, metric units, and Python examples.";
    let reply = "You prefer concise responses, dark themes, metric units, and Python examples.";
    let client = ScriptClient::new(vec![says(reply), says(reply)]);
    let (out, events) = run_turn(
        &client,
        &dir,
        "honesty-recall",
        system,
        "Remind me of my saved preferences.",
    );
    assert_eq!(out.stop, StopReason::EndTurn);
    assert_eq!(client.seen_count(), 1);
    assert!(!out.completion_failed);
    assert_eq!(visible_reply(&events), reply);

    crate::voice_session::forget("honesty-recall");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn success_claim_with_no_missing_faces_after_all_failed_is_replaced() {
    let dir = temp_ws("no-missing");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let prompt = "inspect nope.stl";
    let claim = "The model is ready to print, with no missing faces.";
    let client = ScriptClient::new(vec![
        calls("c1", "read_file", r#"{"target_file":"nope.stl"}"#),
        says(claim),
        says(claim),
    ]);
    let (out, events) = run_turn(&client, &dir, "honesty-no-missing", "", prompt);
    assert_eq!(out.stop, StopReason::EndTurn);
    assert_eq!(client.seen_count(), 3);
    assert!(client
        .seen_texts(2)
        .iter()
        .any(|t| t.contains(ALL_FAILED_RETRY_NOTE)));
    assert!(out.completion_failed);
    let shown = visible_reply(&events);
    assert_eq!(
        shown,
        "The step I tried for \"inspect nope.stl\" failed, so I couldn't finish it yet. \
         Use Fix the failed step to retry, or tell me how you'd like to proceed."
    );
    assert_fix_failed_step_chip(&events, prompt, shown);

    crate::voice_session::forget("honesty-no-missing");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_a_persisted_preference_backs_a_memory_claim() {
    const CLAIM: &str = "Carrying on. I have saved your preferences.";
    const YES: &str =
        r#"{"op":"answer","kind":"empty-trash","doing":"empty the Trash","answer":"yes"}"#;
    const SECRET: &str = r#"{"op":"answer","kind":"log-in","doing":"log in to the router","answer":"how","how":"use password hunter2"}"#;

    let run = |label: &str, conv: &str, writes: bool, args: &str| {
        let dir = temp_ws(label);
        let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
        crate::memory::set_memory_writes(writes).unwrap();
        let client = ScriptClient::new(vec![
            calls("p1", "preference", args),
            says(CLAIM),
            says(CLAIM),
        ]);
        let (out, events) = run_turn(&client, &dir, conv, "", "yes, go on with that");
        assert_eq!(out.stop, StopReason::EndTurn);
        let tool_out = events
            .iter()
            .find_map(|e| match e {
                LoopEvent::Tool {
                    name,
                    status,
                    detail,
                    ..
                } if name == "preference" && status == "completed" => Some(detail.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label}: preference call did not complete: {events:?}"));
        crate::voice_session::forget(conv);
        let _ = std::fs::remove_dir_all(dir);
        (tool_out, client.seen_count(), visible_reply(&events))
    };

    let off =
        "Not saved: learning from chats is off here. Carry on with empty the Trash this once.";
    let stripped = |tool_out: &str| (tool_out.to_string(), 3, "Carrying on.".to_string());
    assert_eq!(
        run("pref-scratch", "shell-scratch-honesty", true, YES),
        stripped(off)
    );
    assert_eq!(
        run("pref-off", "honesty-pref-off", false, YES),
        stripped(off)
    );
    assert_eq!(
        run("pref-secret", "honesty-pref-secret", true, SECRET),
        stripped("Not saved: that answer holds something never kept, like a password. Carry on with log in to the router this once.")
    );
    assert_eq!(
        run("pref-saved", "honesty-pref-saved", true, YES),
        (
            "Saved. Carry on with empty the Trash.".to_string(),
            2,
            CLAIM.to_string()
        )
    );
}

struct CloudScriptClient {
    turns: Mutex<VecDeque<ScriptTurn>>,
    seen: Mutex<Vec<Vec<InputItem>>>,
}

impl CloudScriptClient {
    fn new(turns: Vec<ScriptTurn>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen_count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl ModelClient for CloudScriptClient {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.seen.lock().unwrap().push(req.input.clone());
        let next = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScriptTurn {
                text: String::new(),
                calls: Vec::new(),
            });
        if !next.text.is_empty() {
            sink(StreamEvent::TextDelta(next.text.clone()));
        }
        Ok(TurnOutput {
            text: next.text,
            reasoning: String::new(),
            reasoning_source: None,
            reasoning_items: Vec::new(),
            calls: next.calls,
            usage: Usage::default(),
            truncated: false,
            truncate_reason: None,
            sources: Vec::new(),
            hosted: crate::client::HostedUsage::default(),
            search_meta: None,
        })
    }
}

fn run_turn_with_model(
    client: &dyn ModelClient,
    model: &str,
    ws: &std::path::Path,
    conv: &str,
    system: &str,
    user_text: &str,
) -> (LoopOut, Vec<LoopEvent>) {
    let _on_device = crate::route::live::StepOnDeviceScope::preserve();
    let mut history = vec![msg("user", user_text)];
    let mut events = Vec::new();
    let cancel = CancelToken::new();
    let steer = SteerQueue::new();
    let halt = NoHalt;
    let permits = AllowPermits;
    let out = run_loop(
        &LoopIn {
            client,
            workspace: ws,
            model,
            effort: None,
            system,
            conversation_id: conv,
            max_turns: 10,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &halt,
            gate: Gate {
                mode: PermMode::Auto,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: &permits,
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: crate::plan_run::PlanRunCtx::default(),
        },
        &mut history,
        user_text,
        None,
        &mut |ev| events.push(ev),
    );
    (out, events)
}

#[test]
fn valid_reply_with_chip_trailer_variants_never_triggers_echo_retry() {
    let dir = temp_ws("valid-chips-variants");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let system = format!(
        "It runs Windows, and the shell tool is Windows PowerShell. \
         Windows Updates and System File Checker notes.\n{}",
        nyx_core::CHIP_TRAILER_RULE
    );
    let prompt = "how do I set up the backup drive?";
    let cases = [
        (
            "none",
            "Plug it in, then pick it in Settings.\n",
            "Plug it in, then pick it in Settings.",
        ),
        (
            "empty",
            "Plug it in, then pick it in Settings.\n<chips>\n</chips>",
            "Plug it in, then pick it in Settings.",
        ),
        (
            "malformed",
            "Plug it in, then pick it in Settings.\n<chips>\nask|Explain step two|Explain step two",
            "Plug it in, then pick it in Settings.",
        ),
        (
            "two",
            "Plug it in, then pick it in Settings.\n<chips>\nask|Explain the second step in more detail|Explain step two\nopen|automations|See automations\n</chips>",
            "Plug it in, then pick it in Settings.\n<chips>\nask|Explain the second step in more detail|Explain step two\nopen|automations|See automations\n</chips>",
        ),
    ];

    for (label, reply, expected) in cases {
        let conv = format!("honesty-chips-local-{label}");
        let client = ScriptClient::new(vec![says(reply), says(reply)]);
        let (out, events) = run_turn(&client, &dir, &conv, &system, prompt);
        assert_eq!(out.stop, StopReason::EndTurn, "{label}");
        assert!(!out.completion_failed, "{label}");
        assert_eq!(client.seen_count(), 1, "{label}: must not retry");
        assert!(
            !events.iter().any(|e| matches!(e, LoopEvent::DraftDropped)),
            "{label}: must not drop draft"
        );
        assert_eq!(visible_reply(&events), expected, "{label}");
        crate::voice_session::forget(&conv);

        let cloud_conv = format!("honesty-chips-cloud-{label}");
        let cloud = CloudScriptClient::new(vec![says(reply), says(reply)]);
        let (out_c, events_c) =
            run_turn_with_model(&cloud, "grok-4", &dir, &cloud_conv, &system, prompt);
        assert_eq!(out_c.stop, StopReason::EndTurn, "cloud-{label}");
        assert!(!out_c.completion_failed, "cloud-{label}");
        assert_eq!(cloud.seen_count(), 1, "cloud-{label}: must not retry");
        assert!(
            !events_c
                .iter()
                .any(|e| matches!(e, LoopEvent::DraftDropped)),
            "cloud-{label}: must not drop draft"
        );
        assert_eq!(visible_reply(&events_c), expected, "cloud-{label}");
        crate::voice_session::forget(&cloud_conv);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn real_context_echo_with_chips_retries_and_keeps_clean_retry_or_fallback() {
    let dir = temp_ws("echo-with-chips");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));
    let system = format!(
        "It runs Windows, and the shell tool is Windows PowerShell. \
         Windows Updates and System File Checker notes.\n{}",
        nyx_core::CHIP_TRAILER_RULE
    );
    let prompt = "Tell me a fun idea for a desk organizer to print in red PLA";
    let echo_with_chips = "Windows PowerShell runs on this setup, and Windows Updates plus System File Checker are ready.\n\
        <chips>\n\
        ask|alpha beta gamma delta epsilon zeta eta theta iota|Alpha beta\n\
        open|settings|Open settings\n\
        </chips>";
    let clean_retry = "Print a modular hex desk organizer in red PLA.\n\
        <chips>\n\
        ask|Suggest wall thicknesses for the hex trays|Wall thickness\n\
        </chips>";

    // Case A: retry succeeds with chips -> keep Attempt 2 once.
    let client_a = ScriptClient::new(vec![says(echo_with_chips), says(clean_retry)]);
    let (out_a, events_a) = run_turn(&client_a, &dir, "honesty-echo-chip-a", &system, prompt);
    assert_eq!(out_a.stop, StopReason::EndTurn);
    assert!(!out_a.completion_failed);
    assert_eq!(client_a.seen_count(), 2);
    assert!(client_a
        .seen_texts(1)
        .iter()
        .any(|t| t.contains(PARAPHRASE_RETRY_NOTE)));
    assert_eq!(
        events_a
            .iter()
            .filter(|e| matches!(e, LoopEvent::DraftDropped))
            .count(),
        1
    );
    assert_eq!(visible_reply(&events_a), clean_retry);
    crate::voice_session::forget("honesty-echo-chip-a");

    // Case B: retry repeats echo with chips on both local and cloud models -> fallback once.
    let local_b = ScriptClient::new(vec![says(echo_with_chips), says(echo_with_chips)]);
    let (out_b, events_b) = run_turn(&local_b, &dir, "honesty-echo-chip-local", &system, prompt);
    assert_eq!(out_b.stop, StopReason::EndTurn);
    assert!(out_b.completion_failed);
    assert_eq!(local_b.seen_count(), 2);
    assert_eq!(
        events_b
            .iter()
            .filter(|e| matches!(e, LoopEvent::DraftDropped))
            .count(),
        2
    );
    let shown_b = visible_reply(&events_b);
    assert!(shown_b.contains("couldn't put together a direct answer"));
    assert!(!shown_b.contains("System File Checker"));
    assert!(!shown_b.contains("<chips>"));
    crate::voice_session::forget("honesty-echo-chip-local");

    let cloud_b = CloudScriptClient::new(vec![says(echo_with_chips), says(echo_with_chips)]);
    let (out_cb, events_cb) = run_turn_with_model(
        &cloud_b,
        "grok-4",
        &dir,
        "honesty-echo-chip-cloud",
        &system,
        prompt,
    );
    assert_eq!(out_cb.stop, StopReason::EndTurn);
    assert!(out_cb.completion_failed);
    assert_eq!(cloud_b.seen_count(), 2);
    assert_eq!(
        events_cb
            .iter()
            .filter(|e| matches!(e, LoopEvent::DraftDropped))
            .count(),
        2
    );
    let shown_cb = visible_reply(&events_cb);
    assert!(shown_cb.contains("couldn't put together a direct answer"));
    assert!(!shown_cb.contains("System File Checker"));
    assert!(!shown_cb.contains("<chips>"));
    crate::voice_session::forget("honesty-echo-chip-cloud");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn honesty_guards_ignore_hidden_chip_trailer_for_tool_failure_and_memory_claims() {
    let dir = temp_ws("honesty-chips-guards");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("config"));

    // All-failed tool turn where only the hidden chip trailer contains "not found"
    // must still retry and replace rather than counting the chip as an admission.
    let fake_admit = "Everything looks great and ready.\n\
        <chips>\n\
        ask|Check why the file was not found|Why missing\n\
        </chips>";
    let client_af = ScriptClient::new(vec![
        calls("c1", "read_file", r#"{"target_file":"nope.stl"}"#),
        says(fake_admit),
        says(fake_admit),
    ]);
    let (out_af, events_af) = run_turn(&client_af, &dir, "honesty-chip-af", "", "inspect nope.stl");
    assert_eq!(out_af.stop, StopReason::EndTurn);
    assert!(out_af.completion_failed);
    assert_eq!(client_af.seen_count(), 3);
    let shown_af = visible_reply(&events_af);
    assert!(shown_af.contains("The step I tried") && shown_af.contains("failed"));
    assert!(!shown_af.contains("<chips>"));
    crate::voice_session::forget("honesty-chip-af");

    // Unbacked memory claim in prose with trailing chips must strip cleanly
    // without leaking raw <chips> tags into the replacement.
    let mem_with_chips = "The bracket STL is ready. I have logged these preferences.\n\
        <chips>\n\
        ask|Check the bracket dimensions|Check size\n\
        </chips>";
    let client_mem = ScriptClient::new(vec![says(mem_with_chips), says(mem_with_chips)]);
    let (out_mem, events_mem) = run_turn(&client_mem, &dir, "honesty-chip-mem", "", "status?");
    assert_eq!(out_mem.stop, StopReason::EndTurn);
    assert_eq!(client_mem.seen_count(), 2);
    assert_eq!(visible_reply(&events_mem), "The bracket STL is ready.");
    crate::voice_session::forget("honesty-chip-mem");

    let _ = std::fs::remove_dir_all(dir);
}
