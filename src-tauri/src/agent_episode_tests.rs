//! A scripted model and a fixture desktop drive the real session, engine,
//! episode kernel, gate and span store. Nothing touches the real screen.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nyx_agent::episode::JUDGE_SYSTEM;
use nyx_agent::{
    CancelToken, ClientError, ContentPart, DesktopOps, FunctionCall, InputItem, ModelClient,
    PermMode, ResponsesRequest, StreamEvent, ToolOutput, TurnOutput,
};
use serde_json::json;

use super::*;

const CHAT: &str = "ep-shell-chat";
const GOAL: &str = "Turn on Wi-Fi in Settings";
/// The engine's merge tool, which a desktop task always refuses.
const MERGE: &str = "merge_subagent_work";

#[derive(Clone, Copy)]
enum Act {
    Click,
    Send,
    /// A step the episode always refuses: merging a helper's work.
    Refused,
    /// A click at the Delete button's point with no label of the model's own:
    /// only the driver's hint says what is there.
    BareDelete,
    Done,
}

struct Model {
    script: Vec<Act>,
    calls: AtomicUsize,
    /// Called with the worker call's index, before it answers.
    on_call: Box<dyn Fn(usize) + Send + Sync>,
}

impl Model {
    fn new(script: Vec<Act>) -> Arc<Self> {
        Arc::new(Self {
            script,
            calls: AtomicUsize::new(0),
            on_call: Box::new(|_| {}),
        })
    }
}

fn first_text(req: &ResponsesRequest) -> String {
    match req.input.first() {
        Some(InputItem::Message { content, .. }) => match content.first() {
            Some(ContentPart::InputText(t)) => t.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

impl ModelClient for Model {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        if first_text(req) == *JUDGE_SYSTEM {
            JUDGED
                .lock()
                .expect("judged")
                .push(serde_json::to_string(&nyx_agent::responses_body(req)).unwrap_or_default());
            return Ok(TurnOutput {
                text: "VERIFY_OK".into(),
                ..TurnOutput::default()
            });
        }
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        (self.on_call)(n);
        let act = self.script.get(n).copied().unwrap_or(Act::Done);
        let call = |name: &str, args: serde_json::Value| FunctionCall {
            call_id: format!("c{n}-{name}"),
            name: name.into(),
            arguments: args.to_string(),
        };
        Ok(match act {
            Act::Click => TurnOutput {
                calls: vec![call("click", json!({"x": 10 + n, "y": 40}))],
                ..TurnOutput::default()
            },
            Act::Send => TurnOutput {
                calls: vec![call("click", json!({"x": 900, "y": 40, "label": "Send"}))],
                ..TurnOutput::default()
            },
            Act::Refused => TurnOutput {
                calls: vec![call(MERGE, json!({"id": "helper-1"}))],
                ..TurnOutput::default()
            },
            Act::BareDelete => TurnOutput {
                calls: vec![call("click", json!({"x": 901, "y": 40}))],
                ..TurnOutput::default()
            },
            Act::Done => TurnOutput {
                text: "All set.\nGOAL_COMPLETE".into(),
                ..TurnOutput::default()
            },
        })
    }
}

static DESK_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// What the independent check was sent, one entry per check.
static JUDGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The fixture driver: records each call and answers screenshots with a frame.
struct Fixture;

impl DesktopOps for Fixture {
    fn halted(&self) -> bool {
        false
    }
    fn locked(&self) -> bool {
        false
    }
    fn call(&self, name: &str, args: &serde_json::Value) -> ToolOutput {
        let mut log = DESK_LOG.lock().expect("desk log");
        log.push(format!("{name} {}", args["label"].as_str().unwrap_or("")));
        let n = log.len();
        drop(log);
        if name == "screenshot" {
            return ToolOutput {
                text: "windows: Settings".into(),
                image_data_url: Some(format!("data:image/png;base64,FRAME{n}")),
                failed: false,
                mcp_app: None,
                ..Default::default()
            };
        }
        ToolOutput::ok(format!("{name} ok"))
    }
    /// What the real driver reads beside a call: the control under a click
    /// at the Send button's point, and the window typing goes to.
    fn hint(&self, name: &str, args: &serde_json::Value) -> serde_json::Value {
        let mut hinted = args.clone();
        match name {
            "click" if args["x"] == json!(900) => {
                hinted["_target"] =
                    json!({"label": "Send", "role": "push button", "window": "Mail"});
            }
            "click" if args["x"] == json!(901) => {
                hinted["_target"] =
                    json!({"label": "Delete", "role": "push button", "window": "Files"});
            }
            "type" => hinted["window"] = json!("Terminal"),
            _ => {}
        }
        hinted
    }
}

fn fixture() -> Box<dyn DesktopOps> {
    Box::new(Fixture)
}

fn config(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-shell-episode-run-{label}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("config dir");
    dir
}

fn route(client: Arc<Model>, mode: PermMode) -> Route {
    Route {
        client,
        auth_kind: AuthKind::ApiKey,
        workspace: std::env::temp_dir(),
        mode,
        desktop: true,
        session: SessionMode::Chat,
        voice: String::new(),
        voice_session: None,
        suggestions: false,
        lead: false,
    }
}

fn desk_calls() -> Vec<String> {
    DESK_LOG.lock().expect("desk log").clone()
}

fn reset() {
    DESK_LOG.lock().expect("desk log").clear();
    JUDGED.lock().expect("judged").clear();
}

fn judged() -> Vec<String> {
    JUDGED.lock().expect("judged").clone()
}

/// The episode's panel as the page would read it now.
fn panel_of(cfg: &std::path::Path, open: &crate::episode::Open) -> crate::episode::Panel {
    crate::episode::panel(
        cfg,
        CHAT,
        &open.id,
        open.started_ms,
        open.started_ms,
        None,
        false,
        false,
    )
}

/// The episode's begin and end markers, in order.
fn markers(cfg: &std::path::Path, id: &str) -> Vec<(String, String)> {
    spans(cfg, id)
        .into_iter()
        .filter(|s| s.tool == nyx_agent::episode::EPISODE_TOOL)
        .filter(|s| matches!(s.decision.as_str(), "begin" | "end"))
        .map(|s| (s.decision, s.result))
        .collect()
}

/// The goal step each gated step of the episode ran under.
fn goal_steps(cfg: &std::path::Path, id: &str) -> Vec<(String, String, String)> {
    spans(cfg, id)
        .into_iter()
        .filter(|s| matches!(s.decision.as_str(), "allow" | "park" | "approve" | "deny"))
        .filter(|s| {
            use nyx_agent::harness::{RECOVERY_TOOL, REPLY_TOOL, VERIFY_TOOL};
            !matches!(
                s.tool.as_str(),
                nyx_agent::episode::EPISODE_TOOL | VERIFY_TOOL | REPLY_TOOL | RECOVERY_TOOL
            )
        })
        .map(|s| (s.tool, s.decision, s.goal_step))
        .collect()
}

/// The id of the chat's first episode, read from its spans.
fn episode_id(cfg: &std::path::Path) -> String {
    nyx_agent::harness::read_spans(cfg, CHAT)
        .expect("spans")
        .into_iter()
        .find(|s| !s.episode.is_empty())
        .expect("episode id")
        .episode
}

/// The gate's decision on each click of the chat's first episode, in order.
fn click_decisions(cfg: &std::path::Path) -> Vec<String> {
    spans(cfg, &episode_id(cfg))
        .into_iter()
        .filter(|s| s.tool == "click")
        .map(|s| s.decision)
        .collect()
}

fn park_files(cfg: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(cfg.join("harness").join("park"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The tests share the fixture's statics, so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn spans(config: &std::path::Path, id: &str) -> Vec<nyx_agent::harness::Span> {
    nyx_agent::harness::read_spans(config, CHAT)
        .expect("spans")
        .into_iter()
        .filter(|s| s.episode == id)
        .collect()
}

#[test]
fn an_episode_runs_observe_act_verify_for_two_steps_and_closes_verified() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("two-steps");
    let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
    session.arm_episode(true);
    let model = Model::new(vec![Act::Click, Act::Click, Act::Done]);
    let stop = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(stop, Ok("episode_verified".to_string()));
    let clicks = desk_calls()
        .iter()
        .filter(|c| c.starts_with("click"))
        .count();
    assert_eq!(clicks, 2);
    assert!(
        desk_calls().iter().any(|c| c.starts_with("screenshot")),
        "it looked first"
    );
    // The episode closed with the verified end; the panel reads two steps.
    assert!(session.episode().is_none());
    let all = nyx_agent::harness::read_spans(&cfg, CHAT).expect("spans");
    let id = all
        .iter()
        .find(|s| !s.episode.is_empty())
        .expect("episode id")
        .episode
        .clone();
    let panel = crate::episode::panel(&cfg, CHAT, &id, 0, 0, session.frame(), false, false);
    assert_eq!(panel.header, "Desktop session · 2 steps · 0 min");
    assert_eq!(panel.ended.as_deref(), Some("verified"));
    assert!(
        panel
            .frame
            .as_deref()
            .is_some_and(|f| f.starts_with("data:image/png;base64,FRAME")),
        "the thumbnail is the last screenshot: {:?}",
        panel.frame
    );
}

/// Always mode opens no card, but a Send click can't be undone: it runs only
/// when the person asked for it.
#[test]
fn a_send_step_in_always_runs_only_when_asked_and_opens_no_card() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (label, goal, decision, sends) in [
        ("send-unasked", GOAL, "deny", 0),
        ("send-asked", "Send the drafted message", "allow", 1),
    ] {
        reset();
        let cfg = config(label);
        let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
        session.arm_episode(true);
        let model = Model::new(vec![Act::Click, Act::Send, Act::Done]);
        let first = session.prompt(
            goal,
            Vec::new(),
            route(model, PermMode::Always),
            Box::new(|_| {}),
        );
        assert_eq!(first, Ok("episode_verified".to_string()), "{label}");
        assert!(!cfg.join("harness").join("park").exists(), "{label}");
        let ran = desk_calls().iter().filter(|c| *c == "click Send").count();
        assert_eq!(ran, sends, "{label}: {:?}", desk_calls());
        // The plain click before it runs either way.
        assert_eq!(
            click_decisions(&cfg),
            vec!["allow".to_string(), decision.to_string()],
            "{label}"
        );
        // No card exists to answer: the page's OK finds nothing waiting.
        assert_eq!(
            tauri::async_runtime::block_on(crate::episode_answer()),
            Err(crate::NO_EPISODE_CARD.into()),
            "{label}"
        );
    }
}

#[cfg(desktop)]
#[test]
fn halt_mid_episode_stops_before_the_next_step_and_closes_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("halt");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    // Halt, as the top bar sends it, lands while the second step is thinking.
    let (halter, dir) = (Arc::clone(&session), cfg.clone());
    let model = Arc::new(Model {
        script: vec![Act::Click, Act::Click, Act::Click, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                assert_eq!(halt(&dir, [&halter]), vec![CHAT.to_string()]);
            }
        }),
    });
    let stop = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(stop, Ok("halted".to_string()));
    let clicks = desk_calls()
        .iter()
        .filter(|c| c.starts_with("click"))
        .count();
    assert_eq!(clicks, 1, "{:?}", desk_calls());
    assert!(session.episode().is_none());
    let last = nyx_agent::harness::read_spans(&cfg, CHAT)
        .expect("spans")
        .into_iter()
        .last()
        .expect("a span");
    assert_eq!(
        (
            last.tool.as_str(),
            last.decision.as_str(),
            last.result.as_str()
        ),
        ("episode", "end", "halt")
    );
}

#[test]
fn pause_keeps_the_episode_open_and_stop_ends_it_leaving_an_old_card_alone() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("pause-stop");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    assert!(!session.pause_episode(), "nothing runs yet");
    assert!(!session.stop_episode(), "nothing is open yet");
    // The second worker call pauses the run mid-step.
    let pauser = Arc::clone(&session);
    let model = Arc::new(Model {
        script: vec![Act::Click, Act::Click, Act::Click],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                assert!(pauser.pause_episode());
            }
        }),
    });
    let stop = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(stop, Ok("cancelled".to_string()));
    let open = session.episode().expect("a paused episode stays open");
    assert!(open.paused);
    // A card an older build left, then Stop with nothing running: it ends and
    // the card is neither taken back nor denied.
    let card = format!("epk-{}-9", open.id);
    let park = cfg.join("harness").join("park");
    std::fs::create_dir_all(&park).expect("park dir");
    std::fs::write(
        park.join(format!("{card}.json")),
        format!(
            r#"{{"id":"{card}","path":"E","tool":"click","action":"Click Send","class":"send","ts_ms":1}}"#
        ),
    )
    .expect("park");
    assert!(session.stop_episode());
    assert!(session.episode().is_none());
    assert_eq!(park_files(&cfg), vec![format!("{card}.json")]);
    assert!(!spans(&cfg, &open.id)
        .iter()
        .any(|s| s.decision == "deny" && s.approval_class == "send"));
    let end = spans(&cfg, &open.id).into_iter().last().expect("end span");
    assert_eq!(
        (
            end.tool.as_str(),
            end.decision.as_str(),
            end.result.as_str()
        ),
        ("episode", "end", "stop")
    );
}

#[test]
fn desktop_control_off_runs_a_plain_turn_with_no_episode() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("off");
    let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
    session.arm_episode(true);
    let model = Model::new(vec![Act::Done]);
    let mut r = route(model, PermMode::Always);
    r.desktop = false;
    let stop = session.prompt("hello", Vec::new(), r, Box::new(|_| {}));
    assert_eq!(stop, Ok("end_turn".to_string()));
    assert!(session.episode().is_none());
    assert!(desk_calls().is_empty());
    assert!(nyx_agent::harness::read_spans(&cfg, CHAT)
        .expect("spans")
        .iter()
        .all(|s| s.episode.is_empty()));
}

#[test]
fn an_unarmed_chat_keeps_the_plain_gate_and_arming_lasts_until_the_session_ends() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("armed");
    let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
    assert!(!session.episode_armed());
    let plain = session.prompt(
        "hello",
        Vec::new(),
        route(Model::new(vec![Act::Done]), PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(plain, Ok("end_turn".to_string()));
    assert!(
        session.episode().is_none(),
        "desktop on alone opens no episode"
    );
    session.arm_episode(true);
    let model = Model::new(vec![Act::Click, Act::Done]);
    let ran = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(ran, Ok("episode_verified".to_string()));
    assert!(!session.episode_armed(), "a finished session disarms");
    assert!(session.episode().is_none());
}

#[test]
fn a_hard_step_is_refused_with_no_card_and_the_goal_is_kept() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-resume");
    let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
    session.arm_episode(true);
    let model = Model::new(vec![Act::Click, Act::Refused, Act::Done]);
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    // No card waits: the episode refuses the merge and the goal finishes.
    assert_eq!(first, Ok("episode_verified".to_string()));
    assert!(session.episode().is_none());
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    let id = episode_id(&cfg);
    let step =
        |tool: &str, decision: &str| (tool.to_string(), decision.to_string(), GOAL.to_string());
    assert_eq!(
        goal_steps(&cfg, &id),
        vec![step("click", "allow"), step(MERGE, "deny")]
    );
    let refused: Vec<String> = spans(&cfg, &id)
        .into_iter()
        .filter(|s| s.decision == "deny")
        .map(|s| s.result)
        .collect();
    assert_eq!(
        refused,
        vec![nyx_agent::episode::MERGE_NOT_HERE.to_string()]
    );
    assert_eq!(
        markers(&cfg, &id),
        vec![
            ("begin".to_string(), "open".to_string()),
            ("end".to_string(), "verified".to_string())
        ]
    );
}

#[test]
fn after_a_refused_step_the_next_message_is_its_own_goal() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-steer");
    let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
    session.arm_episode(true);
    let model = Model::new(vec![Act::Refused, Act::Done, Act::Click, Act::Done]);
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(Arc::clone(&model), PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("episode_verified".to_string()));
    assert!(!session.episode_armed(), "a finished session disarms");
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    // The person arms it again and types a new goal: it runs under that goal.
    session.arm_episode(true);
    let second = session.prompt(
        "Open the Bluetooth page instead",
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(second, Ok("episode_verified".to_string()));
    let steps: Vec<(String, String)> = nyx_agent::harness::read_spans(&cfg, CHAT)
        .expect("spans")
        .into_iter()
        .filter(|s| {
            matches!(s.tool.as_str(), "click" | MERGE)
                && matches!(s.decision.as_str(), "allow" | "deny")
        })
        .map(|s| (s.decision, s.goal_step))
        .collect();
    assert_eq!(
        steps,
        vec![
            ("deny".to_string(), GOAL.to_string()),
            (
                "allow".to_string(),
                "Open the Bluetooth page instead".to_string()
            ),
        ]
    );
}

#[cfg(desktop)]
#[test]
fn a_refused_step_then_an_idle_halt_then_a_message_sends_nothing() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-halt");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    let model = Model::new(vec![Act::Refused, Act::Done, Act::Done]);
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(Arc::clone(&model), PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("episode_verified".to_string()));
    assert!(session.episode().is_none());
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    // Halt with no reply running: nobody was mid-reply.
    assert_eq!(halt(&cfg, [&session]), Vec::<String>::new());
    assert!(!session.episode_armed());
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    // The next message is asked after the stamp's millisecond.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let next = session.prompt(
        "what did you do so far?",
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(next, Ok("end_turn".to_string()));
    assert!(
        !desk_calls().iter().any(|c| c.starts_with("click")),
        "a click reached the desktop: {:?}",
        desk_calls()
    );
    let id = episode_id(&cfg);
    assert_eq!(
        markers(&cfg, &id),
        vec![
            ("begin".to_string(), "open".to_string()),
            ("end".to_string(), "verified".to_string())
        ]
    );
    assert!(spans(&cfg, &id).iter().all(|s| s.decision != "approve"));
}

#[cfg(desktop)]
#[test]
fn a_session_armed_after_halt_refuses_its_hard_step_with_no_card() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("halt-answer");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    assert_eq!(halt(&cfg, [&session]), Vec::<String>::new());
    // A session armed after the Halt runs, and its hard step is refused.
    std::thread::sleep(std::time::Duration::from_millis(5));
    session.arm_episode(true);
    let model = Model::new(vec![Act::Refused, Act::Done]);
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("episode_verified".to_string()));
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    let id = episode_id(&cfg);
    let refused: Vec<(String, String)> = spans(&cfg, &id)
        .into_iter()
        .filter(|s| s.decision == "deny")
        .map(|s| (s.tool, s.result))
        .collect();
    assert_eq!(
        refused,
        vec![(
            MERGE.to_string(),
            nyx_agent::episode::MERGE_NOT_HERE.to_string()
        )]
    );
}

#[test]
fn pause_then_continue_keeps_the_goal_after_a_refused_step() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("pause-continue");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    // The merge is refused; Pause lands while the next step is being thought up.
    let pauser = Arc::clone(&session);
    let model = Arc::new(Model {
        script: vec![Act::Refused, Act::Click, Act::Click, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                assert!(pauser.pause_episode());
            }
        }),
    });
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(Arc::clone(&model), PermMode::Always),
        Box::new(|_| {}),
    );
    // The page reads a paused turn as stopped, so nothing queued behind it sends.
    assert_eq!(first, Ok("cancelled".to_string()));
    let open = session.episode().expect("a paused episode stays open");
    assert!(open.paused);
    assert_eq!(
        desk_calls()
            .iter()
            .filter(|c| c.starts_with("click"))
            .count(),
        0
    );
    let paused = panel_of(&cfg, &open);
    assert_eq!(paused.ended, None);
    assert_eq!(paused.parks.len(), 0, "no card: {paused:?}");
    assert_eq!(
        markers(&cfg, &open.id),
        vec![("begin".to_string(), "open".to_string())]
    );
    // Continue goes on with the same goal and finishes it.
    let second = session.prompt(
        RESUME_TEXT,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(second, Ok("episode_verified".to_string()));
    assert!(session.episode().is_none());
    let step =
        |tool: &str, decision: &str| (tool.to_string(), decision.to_string(), GOAL.to_string());
    assert_eq!(
        goal_steps(&cfg, &open.id),
        vec![step(MERGE, "deny"), step("click", "allow")]
    );
    assert_eq!(
        markers(&cfg, &open.id),
        vec![
            ("begin".to_string(), "open".to_string()),
            ("end".to_string(), "verified".to_string())
        ]
    );
    let checks = judged();
    assert_eq!(checks.len(), 1);
    assert!(checks[0].contains(GOAL), "{}", checks[0]);
}

/// The model gave the click no label: only the driver's hint says it lands on
/// Delete, and that is enough to need the person's ask.
#[test]
fn a_hinted_delete_click_runs_only_when_asked_with_no_card_and_no_waiting_line() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (label, goal, decision, clicks) in [
        ("delete-unasked", GOAL, "deny", 0),
        ("delete-asked", "Delete the selected file", "allow", 1),
    ] {
        reset();
        let cfg = config(label);
        let session = Session::spawn_with(CHAT, cfg.clone(), fixture);
        session.arm_episode(true);
        let model = Model::new(vec![Act::BareDelete, Act::Done]);
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let said = Arc::clone(&seen);
        let stop = session.prompt(
            goal,
            Vec::new(),
            route(model, PermMode::Always),
            Box::new(move |event| {
                if let UiEvent::Text { text } = event {
                    said.lock().expect("said").push(text);
                }
            }),
        );
        assert_eq!(stop, Ok("episode_verified".to_string()), "{label}");
        assert!(session.episode().is_none(), "nothing waits on a card");
        assert_eq!(park_files(&cfg), Vec::<String>::new(), "{label}");
        let text = seen.lock().expect("said").concat();
        assert!(!text.contains("Waiting on you"), "{label}: {text}");
        assert!(!text.contains("Approve its card"), "{label}: {text}");
        assert_eq!(click_decisions(&cfg), vec![decision.to_string()], "{label}");
        let ran = desk_calls()
            .iter()
            .filter(|c| c.starts_with("click"))
            .count();
        assert_eq!(ran, clicks, "{label}: {:?}", desk_calls());
    }
}

#[test]
fn switching_desktop_control_off_mid_session_stops_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("switch-off");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    // Settings turns the switch off while the second step is being thought up.
    let switch = Arc::clone(&session);
    let model = Arc::new(Model {
        script: vec![Act::Click, Act::Click, Act::Click, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                assert!(switch.desktop_off(), "a session was open");
            }
        }),
    });
    let stop = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(stop, Ok("cancelled".to_string()));
    let clicks = desk_calls()
        .iter()
        .filter(|c| c.starts_with("click"))
        .count();
    assert_eq!(clicks, 1, "{:?}", desk_calls());
    assert!(session.episode().is_none());
    assert!(
        !session.episode_armed(),
        "it does not come back with the switch"
    );
}

#[test]
fn the_switch_going_off_ends_an_idle_session_and_disarms_an_armed_chat() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("switch-off-idle");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    assert!(!session.desktop_off(), "armed, but nothing was open");
    assert!(!session.episode_armed());
    session.arm_episode(true);
    let pauser = Arc::clone(&session);
    let model = Arc::new(Model {
        script: vec![Act::Click, Act::Click, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                assert!(pauser.pause_episode());
            }
        }),
    });
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("cancelled".to_string()));
    let open = session.episode().expect("a paused episode stays open");
    assert!(session.desktop_off());
    assert!(session.episode().is_none());
    assert!(!session.episode_armed());
    assert_eq!(park_files(&cfg), Vec::<String>::new());
    assert_eq!(panel_of(&cfg, &open).ended.as_deref(), Some("stop"));
}

#[test]
fn a_chat_on_a_desktop_turn_or_session_says_so() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("on-desktop");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    assert!(!session.on_desktop());
    // A plain turn with desktop control on: on the desktop while it runs.
    let (probe, during) = (Arc::clone(&session), Arc::new(Mutex::new(Vec::new())));
    let saw = Arc::clone(&during);
    let model = Arc::new(Model {
        script: vec![Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |_| saw.lock().expect("saw").push(probe.on_desktop())),
    });
    let plain = session.prompt(
        "hello",
        Vec::new(),
        route(Arc::clone(&model), PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(plain, Ok("end_turn".to_string()));
    assert_eq!(*during.lock().expect("saw"), vec![true]);
    assert!(!session.on_desktop(), "over with the turn");
    // The same turn with the switch off never is.
    let mut off = route(model, PermMode::Always);
    off.desktop = false;
    let plain = session.prompt("hello again", Vec::new(), off, Box::new(|_| {}));
    assert_eq!(plain, Ok("end_turn".to_string()));
    assert_eq!(*during.lock().expect("saw"), vec![true, false]);
    // Armed, and then paused mid-session: on the desktop between messages too.
    session.arm_episode(true);
    assert!(session.on_desktop());
    let pauser = Arc::clone(&session);
    let waits = session.prompt(
        GOAL,
        Vec::new(),
        route(
            Arc::new(Model {
                script: vec![Act::Click, Act::Click, Act::Done],
                calls: AtomicUsize::new(0),
                on_call: Box::new(move |n| {
                    if n == 1 {
                        assert!(pauser.pause_episode());
                    }
                }),
            }),
            PermMode::Always,
        ),
        Box::new(|_| {}),
    );
    assert_eq!(waits, Ok("cancelled".to_string()));
    assert!(session.episode().is_some());
    assert!(session.on_desktop());
    assert!(session.stop_episode());
    assert!(!session.on_desktop());
}

#[test]
fn a_refused_step_leaves_no_card_for_the_last_model_call_to_settle() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-mid-turn");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    // During the call that only says it is done, the panel shows no card.
    let (looker, dir) = (Arc::clone(&session), cfg.clone());
    let seen: Arc<Mutex<Vec<usize>>> = Arc::default();
    let heard = Arc::clone(&seen);
    let model = Arc::new(Model {
        script: vec![Act::Refused, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                let open = looker.episode().expect("open");
                heard
                    .lock()
                    .expect("seen")
                    .push(panel_of(&dir, &open).parks.len());
            }
        }),
    });
    let stop = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(*seen.lock().expect("seen"), vec![0]);
    assert_eq!(stop, Ok("episode_verified".to_string()));
    assert!(
        !session.resume_due.load(Ordering::SeqCst),
        "nothing to resume"
    );
    assert!(session.episode().is_none());
    assert_eq!(park_files(&cfg), Vec::<String>::new());
}

#[test]
fn a_refused_step_owes_no_resume_when_the_reply_ends() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-late");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    let model = Model::new(vec![Act::Refused, Act::Done]);
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("episode_verified".to_string()));
    // Nothing waits on an OK, so the end of the reply owes the window nothing.
    assert!(!session.resume_due.load(Ordering::SeqCst));
    assert!(session.episode().is_none());
    let id = episode_id(&cfg);
    assert_eq!(
        goal_steps(&cfg, &id),
        vec![(MERGE.to_string(), "deny".to_string(), GOAL.to_string())]
    );
}

#[test]
fn a_stop_from_the_composer_after_a_pause_ends_the_session() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // Pause then the reply's own Stop, and the other way round: the engine
    // ends the session either way, so the shell must not keep it as paused.
    for (label, pause_first) in [("pause-then-stop", true), ("stop-then-pause", false)] {
        reset();
        let cfg = config(label);
        let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
        session.arm_episode(true);
        let presser = Arc::clone(&session);
        let model = Arc::new(Model {
            script: vec![Act::Click, Act::Click, Act::Click],
            calls: AtomicUsize::new(0),
            on_call: Box::new(move |n| {
                if n == 1 {
                    if pause_first {
                        assert!(presser.pause_episode());
                        presser.cancel();
                    } else {
                        presser.cancel();
                        assert!(presser.pause_episode());
                    }
                }
            }),
        });
        let stop = session.prompt(
            GOAL,
            Vec::new(),
            route(model, PermMode::Always),
            Box::new(|_| {}),
        );
        assert_eq!(stop, Ok("cancelled".to_string()), "{label}");
        let all = nyx_agent::harness::read_spans(&cfg, CHAT).expect("spans");
        let end = all.last().expect("a span");
        assert_eq!(
            (
                end.tool.as_str(),
                end.decision.as_str(),
                end.result.as_str()
            ),
            ("episode", "end", "stop"),
            "{label}"
        );
        assert!(
            session.episode().is_none(),
            "{label}: the shell kept a session the engine ended"
        );
        assert!(!session.episode_armed(), "{label}");
        assert!(!session.on_desktop(), "{label}");
        assert!(
            !session.resume_due.load(Ordering::SeqCst),
            "{label}: a later Continue would be read as a resume"
        );
    }
}

#[test]
fn a_paused_session_after_a_refused_step_waits_for_the_person() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    reset();
    let cfg = config("allow-paused");
    let session = Arc::new(Session::spawn_with(CHAT, cfg.clone(), fixture));
    session.arm_episode(true);
    let pauser = Arc::clone(&session);
    let model = Arc::new(Model {
        script: vec![Act::Refused, Act::Click, Act::Done],
        calls: AtomicUsize::new(0),
        on_call: Box::new(move |n| {
            if n == 1 {
                assert!(pauser.pause_episode());
            }
        }),
    });
    let first = session.prompt(
        GOAL,
        Vec::new(),
        route(Arc::clone(&model), PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(first, Ok("cancelled".to_string()));
    let open = session.episode().expect("a paused episode stays open");
    assert!(open.paused);
    assert_eq!(panel_of(&cfg, &open).parks.len(), 0, "no card");
    // Pause was the person's word: only their own Continue resumes it.
    assert!(session.resume_due.load(Ordering::SeqCst));
    // Their own Continue finishes the goal; the merge stays refused.
    let second = session.prompt(
        RESUME_TEXT,
        Vec::new(),
        route(model, PermMode::Always),
        Box::new(|_| {}),
    );
    assert_eq!(second, Ok("episode_verified".to_string()));
}
