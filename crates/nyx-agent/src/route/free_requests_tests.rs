//! What a free request carries and how it recovers, over the faked OpenRouter
//! of the free-model tests: the shape of the body, a stream that breaks, an
//! empty or garbled answer, and answers kept for the next time.

use super::*;
use crate::client::FunctionCall;
use crate::free_response_cache as answers;
use crate::route::free_gate;

const SUMMARY: &str = "background:summarize";

fn with(v: Value) -> (u16, String) {
    let body = json!({"model": GLM, "choices": [v], "usage": {"prompt_tokens": 9, "completion_tokens": 3, "cost": 0}});
    (200, body.to_string())
}

fn calls(args: &str) -> (u16, String) {
    with(json!({"message": {"role": "assistant", "tool_calls": [
        {"index": 0, "id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": args}},
    ]}, "finish_reason": "tool_calls"}))
}

fn read_file() -> Value {
    json!({"type": "function", "name": "read_file", "description": "Read a file.", "parameters": {
        "type": "object", "properties": {"target_file": {"type": "string"}}, "required": ["target_file"],
    }})
}

struct Heard {
    out: Result<TurnOutput, ClientError>,
    shown: String,
}

fn ask(client: &dyn ModelClient, req: &ResponsesRequest, class: &str) -> Heard {
    let mut shown = String::new();
    let out = live::stream_routed(
        client,
        req,
        &CancelToken::new(),
        &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                shown.push_str(&t);
            }
        },
        class,
    );
    Heard { out, shown }
}

fn asks_for_a_file(session: &str) -> ResponsesRequest {
    let mut req = request(
        session,
        vec![said("debug the failing test in src/queue.rs")],
    );
    req.tools = vec![read_file()];
    req
}

fn left_today(dir: &Path) -> u64 {
    let day = free_budget::load(dir).snapshot(nyx_core::now_ms());
    day.limit - day.used
}

// ---- The body -----------------------------------------------------------------

#[test]
fn every_free_request_streams_and_a_plain_one_asks_for_no_special_server() {
    let (dir, wire) = setup("req-plain", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    say(&grok, "req-plain", "solve for x: 3x + 7 = 22").unwrap();
    ask(
        &grok,
        &request("req-bg", vec![said("sum this up: a b c")]),
        SUMMARY,
    )
    .out
    .unwrap();
    let sent = wire.sent();
    assert_eq!(sent.len(), 2);
    for body in &sent {
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"], json!({"include_usage": true}));
        assert_eq!(body["provider"].get("require_parameters"), None);
        assert_eq!(body.get("reasoning"), None);
        assert_eq!(body.get("parallel_tool_calls"), None);
        // 4,096 for the answer, 8,192 for the thinking GLM can't skip.
        assert_eq!(body["max_tokens"], 12_288);
    }
    all_free(&sent);
}

#[test]
fn a_request_with_tools_needs_a_server_that_takes_them() {
    let (dir, wire) = setup("req-tools", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|_| calls(r#"{"target_file":"README.md"}"#));
    let grok = Grok::default();
    let out = ask(&grok, &asks_for_a_file("req-tools"), "chat:default").out;
    assert_eq!(out.unwrap().calls.len(), 1);
    let body = &wire.sent()[0];
    assert_eq!(body["provider"]["require_parameters"], true);
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    assert_eq!(body.get("parallel_tool_calls"), None);
    all_free(&wire.sent());
}

#[test]
fn a_message_no_free_model_can_hold_is_not_sent() {
    let (dir, wire) = setup("req-large", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let before = left_today(&dir);
    let grok = Grok::default();
    let text = "word ".repeat(260_000);
    let out = say(&grok, "req-large", &format!("### file:big.log\n{text}"));
    let why = out.unwrap_err().to_string();
    assert!(why.contains("“big.log” is too large"), "{why}");
    assert_eq!(wire.sent().len(), 0);
    assert_eq!(left_today(&dir), before);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

// ---- Answers that aren't ------------------------------------------------------

#[test]
fn an_empty_answer_moves_to_the_next_free_model_once() {
    let (dir, wire) = setup("req-empty", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| match b["model"].as_str() {
        Some(GLM) => with(json!({"message": {"content": ""}, "finish_reason": "stop"})),
        Some(m) => ok(m),
        None => error(500),
    });
    let grok = Grok::default();
    let heard = ask(
        &grok,
        &request("req-empty", vec![said("solve for x: 3x + 7 = 22")]),
        "chat:default",
    );
    assert_eq!(heard.out.unwrap().text, "hello for free");
    assert_eq!(heard.shown, "hello for free");
    assert_eq!(wire.asked(), [GLM, FLINT]);

    wire.answers(|_| with(json!({"message": {"content": ""}, "finish_reason": "stop"})));
    wire.sent.lock().unwrap().clear();
    let heard = ask(
        &grok,
        &request("req-empty-2", vec![said("solve for x: 3x + 7 = 22")]),
        "chat:default",
    );
    assert_eq!(heard.shown, "");
    assert_eq!(wire.asked().len(), 2, "never more than one more try");
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn arguments_with_words_around_them_are_mended_here() {
    let args = "Here you go:\n```json\n{\"target_file\": \"README.md\"}\n```";
    let (dir, wire) = setup("req-mend", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(move |_| calls(args));
    let grok = Grok::default();
    let turn = ask(&grok, &asks_for_a_file("req-mend"), "chat:default")
        .out
        .unwrap();
    assert_eq!(turn.calls[0].arguments, r#"{"target_file":"README.md"}"#);
    assert_eq!(wire.sent().len(), 1);
}

#[test]
fn arguments_that_can_be_read_two_ways_go_to_the_next_free_model() {
    let (dir, wire) = setup("req-garbled", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| match b["model"].as_str() {
        Some(GLM) => calls(r#"{"target_file":"a"} or {"target_file":"b"}"#),
        _ => calls(r#"{"target_file":"b"}"#),
    });
    let grok = Grok::default();
    let turn = ask(&grok, &asks_for_a_file("req-garbled"), "chat:default")
        .out
        .unwrap();
    let arguments: Vec<&str> = turn.calls.iter().map(|c| c.arguments.as_str()).collect();
    assert_eq!(arguments, [r#"{"target_file":"b"}"#]);
    assert_eq!(wire.asked(), [GLM, FLINT]);
}

#[test]
fn only_one_reading_counts_as_a_repair() {
    let mend = |arguments: &str| {
        let mut turn = TurnOutput {
            calls: vec![FunctionCall {
                call_id: "c".into(),
                name: "t".into(),
                arguments: arguments.into(),
            }],
            ..TurnOutput::default()
        };
        providers::repair_calls(&mut turn).then(|| turn.calls[0].arguments.clone())
    };
    assert_eq!(mend("{\"a\":1}").as_deref(), Some("{\"a\":1}"));
    assert_eq!(mend("sure: {\"a\":1}.").as_deref(), Some("{\"a\":1}"));
    for bad in [
        "{\"a\":1",
        "{\"a\":1}{\"a\":2}",
        "[{\"a\":1}]",
        "{\"a\":1} or [2]",
        "a: 1",
        "} {\"a\":1}",
    ] {
        assert_eq!(mend(bad), None, "{bad}");
    }
}

// ---- Streams that break -------------------------------------------------------

const PART: &str = r#"data: {"model":"z-ai/glm-5.3:free","choices":[{"delta":{"content":"Half an"}}]}

"#;

#[test]
fn a_break_after_words_keeps_them_and_rests_the_model() {
    let upstream = r#"data: {"error":{"code":429,"message":"Provider returned error","metadata":{"provider_name":"SomeHost"}},"choices":[{"delta":{},"finish_reason":"error"}]}

"#;
    let bare = r#"data: {"choices":[{"delta":{},"finish_reason":"error"}]}

"#;
    for (name, end) in [("upstream", upstream), ("bare", bare), ("dropped", "")] {
        let (dir, wire) = setup(&format!("req-cut-{name}"), json!(true));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        *wire.stream.lock().unwrap() = Some(format!("{PART}{end}"));
        let grok = Grok::default();
        let session = format!("req-cut-{name}");
        let heard = ask(
            &grok,
            &request(&session, vec![said("solve for x: 3x + 7 = 22")]),
            "chat:default",
        );
        assert_eq!(heard.shown, "Half an", "{name}");
        assert!(
            matches!(heard.out, Err(ClientError::CutOff(_))),
            "{name}: {:?}",
            heard.out
        );
        assert!(free_gate::take_cut(), "{name}");
        assert!(!free_gate::take_cut(), "{name}: told once");
        assert_eq!(wire.asked(), [GLM], "{name}");
        // The model that broke off rests: the next step starts on another.
        *wire.stream.lock().unwrap() = None;
        say(&grok, &session, "solve for y: 2y - 4 = 10").unwrap();
        assert_eq!(wire.asked().last().unwrap(), FLINT, "{name}");
        assert_eq!(grok.0.load(Ordering::SeqCst), 0);
        all_free(&wire.sent());
    }
}

#[test]
fn a_used_up_day_after_words_ends_the_turn_there() {
    let (dir, wire) = setup("req-cut-day", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let end = format!("data: {DAY_SPENT}\n\n");
    *wire.stream.lock().unwrap() = Some(format!("{PART}{end}"));
    let grok = Grok::default();
    let heard = ask(
        &grok,
        &request("req-cut-day", vec![said("solve for x: 3x + 7 = 22")]),
        "chat:default",
    );
    assert_eq!(heard.shown, "Half an");
    assert!(
        matches!(
            heard.out,
            Err(ClientError::FreePool(FreeStop::DailyCap { .. }))
        ),
        "{:?}",
        heard.out
    );
    assert!(!free_gate::take_cut());
    assert_eq!(wire.sent().len(), 1);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn a_tool_call_that_never_ended_is_not_returned() {
    let (dir, wire) = setup("req-half-call", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let half = r#": OPENROUTER PROCESSING

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"target_file\":\"a\"}"}}]}}]}

"#;
    *wire.stream.lock().unwrap() = Some(half.into());
    let grok = Grok::default();
    let heard = ask(&grok, &asks_for_a_file("req-half-call"), "chat:default");
    assert!(heard.out.is_err(), "{:?}", heard.out);
    assert_eq!(
        wire.sent().len(),
        3,
        "the first try and the step's two retries"
    );
    all_free(&wire.sent());
}

// ---- Saved answers ------------------------------------------------------------

fn sum_up(grok: &Grok, session: &str, text: &str) -> Result<TurnOutput, ClientError> {
    ask(grok, &request(session, vec![said(text)]), SUMMARY).out
}

#[test]
fn the_same_task_twice_costs_one_request() {
    let (dir, wire) = setup("req-reuse", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    let before = left_today(&dir);
    assert_eq!(
        sum_up(&grok, "a", "one two").unwrap().text,
        "hello for free"
    );
    let again = ask(&grok, &request("b", vec![said("one two")]), SUMMARY);
    assert_eq!(again.out.unwrap().text, "hello for free");
    assert_eq!(again.shown, "hello for free");
    assert_eq!(wire.sent().len(), 1);
    assert_eq!(before - left_today(&dir), 1);
    let v = answers::view(&dir);
    assert_eq!((v.on, v.kept, v.saved_this_week), (true, 1, 1));

    sum_up(&grok, "a", "one two three").unwrap();
    assert_eq!(wire.sent().len(), 2, "other input");
    let class = "background:classify";
    let req = request("a", vec![said("one two")]);
    ask(&grok, &req, class).out.unwrap();
    assert_eq!(wire.sent().len(), 3, "another task");
    all_free(&wire.sent());
}

#[test]
fn an_answer_on_its_way_is_not_saved_after_a_clear_or_a_deleted_chat() {
    let drops: [fn(&std::path::Path); 2] = [
        |dir| answers::clear(dir).unwrap(),
        |dir| answers::forget_chat(dir, "gone"),
    ];
    for (n, drop_saved) in drops.into_iter().enumerate() {
        let (dir, wire) = setup(&format!("req-cleared-{n}"), json!(true));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        let at = dir.clone();
        wire.answers(move |b| {
            drop_saved(&at);
            ok(b["model"].as_str().unwrap())
        });
        let grok = Grok::default();
        assert_eq!(
            sum_up(&grok, "gone", "one two").unwrap().text,
            "hello for free"
        );
        assert_eq!(answers::view(&dir).kept, 0, "{n}");
        // The next one, with nothing dropped meanwhile, is saved again.
        wire.answers(|b| ok(b["model"].as_str().unwrap()));
        sum_up(&grok, "gone", "one two").unwrap();
        assert_eq!(answers::view(&dir).kept, 1, "{n}");
    }
}

#[test]
fn chat_and_tools_are_never_saved() {
    let (dir, wire) = setup("req-no-reuse", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    // Asking for a reply again is a chat turn like the first.
    say(&grok, "again", "solve for x: 3x + 7 = 22").unwrap();
    say(&grok, "again", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.sent().len(), 2);
    let mut tools = asks_for_a_file("again-tools");
    tools.tools = vec![read_file()];
    ask(&grok, &tools, SUMMARY).out.unwrap();
    ask(&grok, &tools, SUMMARY).out.unwrap();
    assert_eq!(wire.sent().len(), 4);
    assert_eq!(answers::view(&dir).kept, 0);
}

#[test]
fn errors_and_half_answers_are_not_saved() {
    let (dir, wire) = setup("req-not-saved", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    *wire.stream.lock().unwrap() = Some(PART.into());
    assert!(sum_up(&grok, "a", "one").is_err());
    *wire.stream.lock().unwrap() = None;
    wire.answers(|_| with(json!({"message": {"content": "cut"}, "finish_reason": "length"})));
    let _ = sum_up(&grok, "a", "two");
    wire.answers(|_| with(json!({"message": {"content": ""}, "finish_reason": "stop"})));
    let _ = sum_up(&grok, "a", "three");
    wire.answers(|_| (429, DAY_SPENT.into()));
    assert!(sum_up(&grok, "a", "four").is_err());
    assert_eq!(answers::view(&dir).kept, 0);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
    all_free(&wire.sent());
}

#[test]
fn a_saved_answer_still_comes_when_the_day_is_used_up() {
    let (dir, wire) = setup("req-day-reuse", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    sum_up(&grok, "a", "one two").unwrap();
    let mut ledger = load_quota(&dir);
    ledger.openrouter.free_daily_remaining = Some(0);
    save_quota(&dir, &ledger).unwrap();
    assert_eq!(
        sum_up(&grok, "a", "one two").unwrap().text,
        "hello for free"
    );
    assert!(sum_up(&grok, "a", "new").is_err());
    assert_eq!(wire.sent().len(), 1);
}

#[test]
fn the_switch_clear_a_deleted_chat_and_disconnecting_each_end_reuse() {
    let (dir, wire) = setup("req-forget", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    let kept = || answers::view(&dir).kept;
    let mut sent = 0;
    let mut asks_again = |why: &str| {
        sum_up(&grok, "chat-1", "one two").unwrap();
        sent += 1;
        assert_eq!(wire.sent().len(), sent, "{why}");
    };
    asks_again("the first");

    answers::set_enabled(&dir, false).unwrap();
    asks_again("switched off");
    answers::set_enabled(&dir, true).unwrap();
    assert_eq!(kept(), 1);

    answers::clear(&dir).unwrap();
    assert_eq!(kept(), 0);
    asks_again("cleared");

    answers::forget_chat(&dir, "chat-2");
    assert_eq!(kept(), 1);
    // Another chat that got the saved answer is tied to it too.
    sum_up(&grok, "chat-2", "one two").unwrap();
    answers::forget_chat(&dir, "chat-2");
    assert_eq!(kept(), 0);
    asks_again("the chat was deleted");

    privacy_changed(&dir);
    assert_eq!(kept(), 0);
    asks_again("the privacy setting changed");

    assert_eq!(kept(), 1);
    openrouter::disconnect(&dir).unwrap();
    assert_eq!(kept(), 0);
}

#[test]
fn a_changed_chain_or_privacy_setting_is_another_answer() {
    let (dir, wire) = setup("req-key", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let grok = Grok::default();
    sum_up(&grok, "a", "one two").unwrap();
    {
        let _routing = Retain::on();
        sum_up(&grok, "a", "one two").unwrap();
        assert_eq!(wire.sent().len(), 2, "privacy");
        select(&dir, Selection::Model(GEMMA_31.into())).unwrap();
        sum_up(&grok, "a", "one two").unwrap();
        assert_eq!(wire.sent().len(), 3, "the order of the models");
    }
}

#[test]
fn the_same_task_at_the_same_time_is_sent_once() {
    let (dir, wire) = setup("req-flight", json!(true));
    let (here, arrived) = mpsc::channel();
    let (release, go) = mpsc::channel::<()>();
    let go = Mutex::new(go);
    wire.answers(move |b| {
        here.send(()).unwrap();
        go.lock().unwrap().recv().unwrap();
        ok(b["model"].as_str().unwrap())
    });
    let task = || {
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        sum_up(&Grok::default(), "a", "one two").unwrap().text
    };
    std::thread::scope(|s| {
        let first = s.spawn(task);
        arrived.recv().unwrap();
        let second = s.spawn(task);
        std::thread::sleep(Duration::from_millis(200));
        release.send(()).unwrap();
        drop(release);
        assert_eq!(first.join().unwrap(), "hello for free");
        assert_eq!(second.join().unwrap(), "hello for free");
    });
    assert_eq!(wire.sent().len(), 1);
    assert_eq!(answers::view(&dir).saved_this_week, 1);
}

// ---- A whole turn --------------------------------------------------------------

struct NeverHalt;
impl crate::run::HaltCheck for NeverHalt {
    fn halted(&self) -> bool {
        false
    }
}

struct Turn {
    stop: crate::run::StopReason,
    history: Vec<InputItem>,
    /// Every "The response was interrupted.", and whether it goes on by itself.
    breaks: Vec<bool>,
    shown: String,
}

fn turn(grok: &Grok, dir: &Path, session: &str, mut history: Vec<InputItem>) -> Turn {
    let (cancel, steer) = (CancelToken::new(), crate::run::SteerQueue::new());
    let input = crate::run::LoopIn {
        client: grok,
        workspace: dir,
        model: "grok-4.7",
        effort: None,
        system: "sys",
        conversation_id: session,
        max_turns: 8,
        usage_base: Default::default(),
        cancel: &cancel,
        steer: &steer,
        halt: &NeverHalt,
        gate: crate::gate::Gate::phase_readonly(),
        desktop: None,
        permits: &crate::gate::ClosedPermits,
        perms: None,
        context_length: 350_000,
        tasks: None,
        depth: 0,
        agent_id: None,
        shared_client: None,
        shared_permits: None,
        shared_desktop: None,
        plan: Default::default(),
};
    let (mut breaks, mut shown) = (Vec::new(), String::new());
    let mut mark = 0usize;
    let out = crate::run::run_loop(
        &input,
        &mut history,
        "solve for x: 3x + 7 = 22",
        None,
        &mut |ev| match ev {
            crate::run::LoopEvent::Interrupted { resuming } => breaks.push(resuming),
            crate::run::LoopEvent::DraftDropped => shown.truncate(mark),
            crate::run::LoopEvent::Text(t) => {
                shown.push_str(&t);
                // A tool-free resume replaces from mark 0 (start of this attempt).
            }
            crate::run::LoopEvent::Tool { .. } => mark = shown.len(),
            _ => {}
        },
    );
    Turn {
        stop: out.stop,
        history,
        breaks,
        shown,
    }
}

fn replies(history: &[InputItem]) -> Vec<String> {
    history
        .iter()
        .filter_map(|item| match item {
            InputItem::Message { role, content } if role == "assistant" => Some(content),
            _ => None,
        })
        .flatten()
        .filter_map(|part| match part {
            ContentPart::InputText(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_reply_that_breaks_off_goes_on_with_the_next_free_model_once() {
    let (dir, wire) = setup("req-turn-goes-on", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| match b["model"].as_str() {
        Some(GLM) => (200, PART.into()),
        Some(m) => ok(m),
        None => error(500),
    });
    let grok = Grok::default();
    let t = turn(&grok, &dir, "req-turn-goes-on", Vec::new());
    assert_eq!(t.stop, crate::run::StopReason::EndTurn);
    assert_eq!(t.breaks, [true]);
    // A rewrite on the next free model replaces the cut-off draft.
    assert_eq!(t.shown, "hello for free");
    assert_eq!(replies(&t.history), ["hello for free"]);
    assert_eq!(wire.asked(), [GLM, FLINT]);
    // The next model is given the words already on screen.
    let next = wire.sent()[1]["messages"].to_string();
    assert_eq!(next.matches("Half an").count(), 1, "{next}");
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
    all_free(&wire.sent());
}

#[test]
fn a_second_break_ends_the_turn_and_keeps_both_parts() {
    let (dir, wire) = setup("req-turn-stops", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|_| (200, PART.into()));
    let grok = Grok::default();
    let t = turn(&grok, &dir, "req-turn-stops", Vec::new());
    assert_eq!(
        t.stop,
        crate::run::StopReason::Error("The response was interrupted.".into())
    );
    assert_eq!(t.breaks, [true, false]);
    // Identical cut-off retries keep one partial in history.
    assert_eq!(replies(&t.history), ["Half an"]);
    assert_eq!(wire.asked(), [GLM, FLINT]);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

/// `rounds` earlier turns that each read a file of about 15,000 tokens.
fn long_work(rounds: usize) -> Vec<InputItem> {
    let mut out = Vec::new();
    for i in 0..rounds {
        let id = format!("call_{i}");
        out.push(said(&format!("read part {i}")));
        out.push(InputItem::FunctionCall {
            call_id: id.clone(),
            name: "read_file".into(),
            arguments: format!(r#"{{"target_file":"part{i}.txt"}}"#),
        });
        out.push(InputItem::FunctionCallOutput {
            call_id: id,
            output: format!("part {i} ").repeat(7_500),
        });
        out.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(format!("That was part {i}."))],
        });
    }
    out
}

#[test]
fn a_long_chat_is_shortened_here_without_a_request_for_a_summary() {
    let (dir, wire) = setup("req-turn-long", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    let t = turn(&grok, &dir, "req-turn-long", long_work(14));
    assert_eq!(t.stop, crate::run::StopReason::EndTurn);
    assert_eq!(wire.sent().len(), 1);
    let body = wire.sent()[0].to_string();
    assert!(body.len() / 4 < 100_000, "{} bytes", body.len());
    // Every turn is still there, in the request and in the chat.
    for i in 0..14 {
        assert!(body.contains(&format!("That was part {i}.")), "{i}");
    }
    assert_eq!(replies(&t.history).len(), 15);
}

#[test]
fn a_connection_check_of_a_free_model_streams_too() {
    let (dir, wire) = setup("req-probe", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|_| with(json!({"message": {"content": "Ready."}, "finish_reason": "stop"})));
    let probe = |span: &str| providers::probe_model(&dir, &format!("openrouter/{GLM}"), span);
    assert!(probe("span-1").unwrap());
    let body = &wire.sent()[0];
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    wire.answers(|_| (200, PART.into()));
    assert!(probe("span-2").is_err());
    all_free(&wire.sent());
}

#[test]
fn a_429_or_402_in_any_form_is_never_paid_around_or_saved() {
    let platform = r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-min","metadata":{"headers":{"Retry-After":"1"}}}}"#;
    let upstream = r#"{"error":{"code":429,"message":"Provider returned error","metadata":{"provider_name":"SomeHost"}}}"#;
    let owes = r#"{"error":{"code":402,"message":"Insufficient credits"}}"#;
    for (name, status, fault) in [
        ("platform", 429, platform),
        ("upstream", 429, upstream),
        ("owes", 402, owes),
    ] {
        for form in ["http", "in-200", "sse", "sse-after-words"] {
            let label = format!("req-fault-{name}-{form}");
            let (dir, wire) = setup(&label, json!(true));
            let _cfg = crate::perm::ConfigGuard::set(&dir);
            let _routing = Retain::on();
            let _clock = FakeClock::at(nyx_core::now_ms());
            let first = AtomicUsize::new(0);
            wire.answers(move |b| {
                if first.fetch_add(1, Ordering::SeqCst) > 0 {
                    return ok(b["model"].as_str().unwrap());
                }
                match form {
                    "http" => (status, fault.into()),
                    "in-200" => (200, fault.into()),
                    "sse" => (200, format!("data: {fault}\n\n")),
                    _ => (200, format!("{PART}data: {fault}\n\n")),
                }
            });
            let grok = Grok::default();
            let out = sum_up(&grok, &label, "one two three");
            let stops = name == "owes" || form == "sse-after-words";
            assert_eq!(out.is_err(), stops, "{label}: {out:?}");
            if let Ok(out) = out {
                assert_eq!(out.text, "hello for free", "{label}");
            }
            let asked = wire.asked();
            assert_eq!(asked.len(), if stops { 1 } else { 2 }, "{label}");
            assert_eq!(answers::view(&dir).kept, usize::from(!stops), "{label}");
            assert_eq!(grok.0.load(Ordering::SeqCst), 0, "{label}");
            all_free(&wire.sent());
        }
    }
}
