//! Large reads in a bound project chat, driven through [`NativeEngine`].
//! The scripted chat here also serves the later context tests.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::work::test_support::{git, git_repo, scratch};
use crate::{
    AuthKind, CancelToken, ClientError, Engine, EngineParts, FunctionCall, Gate, HaltCheck,
    InputItem, ModelClient, NativeEngine, NoCards, PermMode, PlanRunCtx, ResponsesRequest,
    SteerQueue, StreamEvent, TurnOutput,
};

type Step = Box<dyn FnMut(&ResponsesRequest) -> TurnOutput + Send>;

/// A model that answers the chat's own calls from a script and every side
/// call (no tools, another conversation, a set format) with `side`.
pub(crate) struct Script {
    id: String,
    steps: Mutex<VecDeque<Step>>,
    side: Mutex<Step>,
    pub(crate) seen: Mutex<Vec<ResponsesRequest>>,
    pub(crate) sides: Mutex<Vec<ResponsesRequest>>,
}

pub(crate) fn reply(text: &str) -> TurnOutput {
    TurnOutput {
        text: text.into(),
        ..Default::default()
    }
}

pub(crate) fn calls(list: &[(&str, &str, Value)]) -> TurnOutput {
    TurnOutput {
        calls: list
            .iter()
            .map(|(id, name, args)| FunctionCall {
                call_id: (*id).into(),
                name: (*name).into(),
                arguments: args.to_string(),
            })
            .collect(),
        ..Default::default()
    }
}

pub(crate) fn call(id: &str, name: &str, args: Value) -> TurnOutput {
    calls(&[(id, name, args)])
}

pub(crate) fn read(id: &str, path: &str) -> TurnOutput {
    call(id, "read_file", json!({ "target_file": path }))
}

pub(crate) fn output<'a>(items: &'a [InputItem], id: &str) -> Option<&'a str> {
    items.iter().find_map(|item| match item {
        InputItem::FunctionCallOutput { call_id, output } if call_id == id => Some(output.as_str()),
        _ => None,
    })
}

pub(crate) fn text_of(req: &ResponsesRequest) -> String {
    req.input
        .iter()
        .map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => output.clone(),
            other => crate::compact::message_text(other),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        if crate::judge::is_judge_request(req) {
            return Ok(reply(&crate::judge::passing_verdict(req)));
        }
        let summary = req.input.last().is_some_and(|item| {
            crate::compact::message_text(item).contains(crate::compact::LIKE_CHAT_NOTE)
        });
        let mut turn = if summary
            || req.conversation_id != self.id
            || req.tools.is_empty()
            || req.text_format.is_some()
        {
            self.sides.lock().unwrap().push(req.clone());
            (self.side.lock().unwrap())(req)
        } else {
            self.seen.lock().unwrap().push(req.clone());
            let step = self.steps.lock().unwrap().pop_front();
            match step {
                Some(mut step) => step(req),
                None => reply(FINAL),
            }
        };
        if !turn.text.is_empty() {
            sink(StreamEvent::TextDelta(turn.text.clone()));
        }
        if turn.usage.input_tokens == 0 {
            turn.usage.input_tokens = crate::estimate_input_tokens(&req.input);
        }
        turn.usage.output_tokens = 50;
        Ok(turn)
    }
}

pub(crate) const FINAL: &str = "I looked through the handlers and found nothing else to change.";

struct NoHalt;

impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

/// A git repository bound to a project chat, with its own config folder.
pub(crate) struct Chat {
    root: PathBuf,
    pub(crate) ws: PathBuf,
    pub(crate) cfg: PathBuf,
    pub(crate) id: String,
    pub(crate) model: Arc<Script>,
    pub(crate) engine: NativeEngine,
    _cfg: crate::perm::ConfigGuard,
}

impl Chat {
    pub(crate) fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = scratch(name);
        let (ws, cfg) = (root.join("ws"), root.join("cfg"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        let guard = crate::perm::ConfigGuard::set(&cfg);
        git_repo(&ws);
        for (path, body) in files {
            std::fs::write(ws.join(path), body).unwrap();
        }
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "--allow-empty", "-m", "files"]);
        let id = format!("{name}-{}", std::process::id());
        crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
        crate::code_guard::set_chat_only(&id, false);
        crate::code_guard::set_project_chat(&id, true);
        crate::code_panel::bind_session(&id, &cfg, Some(&ws));
        let model = Arc::new(Script {
            id: id.clone(),
            steps: Mutex::default(),
            side: Mutex::new(Box::new(|_| reply("Summary: work in progress."))),
            seen: Mutex::default(),
            sides: Mutex::default(),
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: model.clone(),
            workspace: ws.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "You are a coding assistant.".into(),
            conversation_id: id.clone(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 0,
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
        engine.set_plan_ctx(PlanRunCtx::user(nyx_core::wire::PlanTrigger::Composer));
        engine.set_context_length(200_000);
        Self {
            root,
            ws,
            cfg,
            id,
            model,
            engine,
            _cfg: guard,
        }
    }

    pub(crate) fn then(&self, turn: TurnOutput) {
        self.then_with(move |_| turn.clone());
    }

    pub(crate) fn then_with(
        &self,
        step: impl FnMut(&ResponsesRequest) -> TurnOutput + Send + 'static,
    ) {
        self.model.steps.lock().unwrap().push_back(Box::new(step));
    }

    pub(crate) fn on_side(
        &self,
        side: impl FnMut(&ResponsesRequest) -> TurnOutput + Send + 'static,
    ) {
        *self.model.side.lock().unwrap() = Box::new(side);
    }

    /// One user turn; the stop reason it ended with.
    pub(crate) fn ask(&mut self, text: &str) -> String {
        let mut stop = String::new();
        self.engine
            .prompt(text, None, &mut |event| {
                if let nyx_core::wire::AcpEvent::Done { stop_reason, .. } = event {
                    stop = stop_reason;
                }
            })
            .unwrap();
        stop
    }

    pub(crate) fn last(&self) -> Vec<InputItem> {
        self.model
            .seen
            .lock()
            .unwrap()
            .last()
            .expect("a model call")
            .input
            .clone()
    }

    pub(crate) fn out(&self, id: &str) -> String {
        output(&self.last(), id)
            .unwrap_or_else(|| panic!("no output for {id}"))
            .to_string()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        crate::code_guard::set(&self.id, None);
        crate::code_guard::set_project_chat(&self.id, false);
        crate::code_panel::bind_session(&self.id, &self.cfg, None);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const ASK: &str = "The Add function returns the wrong value, please correct it";

fn source(lines: usize) -> String {
    (0..lines)
        .map(|i| format!("def handler_{i:04}(request): return process(request, {i:04})\n"))
        .collect()
}

fn spool_path(body: &str) -> String {
    body.split("is spooled at `")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .unwrap_or_else(|| panic!("no spool path in {body}"))
        .to_string()
}

fn summary_calls(chat: &Chat) -> usize {
    chat.model
        .sides
        .lock()
        .unwrap()
        .iter()
        .filter(|req| text_of(req).contains("<tool_output_summary_request>"))
        .count()
}

#[test]
fn a_large_source_file_arrives_whole_with_no_side_call() {
    let body = source(300);
    assert!(body.len() > 16_000, "{}", body.len());
    let mut chat = Chat::new("reads-whole", &[("big.py", &body)]);
    chat.then(read("c1", "big.py"));
    chat.then(call("c2", "grep", json!({ "pattern": "handler" })));
    chat.ask(ASK);

    let got = chat.out("c1");
    let lines: Vec<&str> = got
        .lines()
        .map(|line| line.split_once('|').map_or(line, |(_, rest)| rest))
        .collect();
    assert_eq!(lines, body.lines().collect::<Vec<_>>(), "{got}");
    let hits = chat.out("c2");
    assert!(
        hits.starts_with("big.py:1:def handler_0000(request): return process(request, 0000)\n"),
        "{hits}"
    );
    assert_eq!(summary_calls(&chat), 0);
}

#[test]
fn parallel_large_reads_arrive_whole_too() {
    let body = source(300);
    let mut chat = Chat::new("reads-parallel", &[("big.py", &body), ("other.py", &body)]);
    chat.then(calls(&[
        ("c1", "read_file", json!({ "target_file": "big.py" })),
        ("c2", "read_file", json!({ "target_file": "other.py" })),
        (
            "c3",
            "grep",
            json!({ "pattern": "handler", "path": "big.py" }),
        ),
    ]));
    chat.ask(ASK);
    for id in ["c1", "c2"] {
        let got = chat.out(id);
        assert!(
            got.starts_with("1|def handler_0000(request): return process(request, 0000)\n"),
            "{got}"
        );
        assert!(got.contains("|def handler_0299(request)"), "{got}");
    }
    assert!(chat.out("c3").starts_with("big.py:1:def handler_0000"));
    assert_eq!(summary_calls(&chat), 0);
}

#[test]
fn long_command_output_is_spooled_outside_the_repo_and_reads_back_plain() {
    let body = source(540);
    assert!(body.len() > 30_000, "{}", body.len());
    let mut chat = Chat::new("reads-spool", &[("big.py", &body)]);
    chat.then(call(
        "c1",
        "run_terminal_command",
        json!({ "command": "cat big.py" }),
    ));
    chat.then_with(|req| read("c2", &spool_path(output(&req.input, "c1").unwrap())));
    chat.then_with(|req| {
        let path = spool_path(output(&req.input, "c1").unwrap());
        call(
            "c3",
            "grep",
            json!({ "pattern": "handler_0001", "path": path }),
        )
    });
    chat.then(call("c4", "grep", json!({ "pattern": "handler_0002" })));
    chat.ask(ASK);

    let compacted = chat.out("c1");
    assert!(
        compacted.starts_with("<tool_output_compact tool=\"run_terminal_command\""),
        "{compacted}"
    );
    assert_eq!(git(&chat.ws, &["status", "--short", "--ignored"]), "");
    let path = PathBuf::from(spool_path(&compacted));
    assert!(path.starts_with(chat.cfg.join("tool-output")), "{path:?}");

    let again = chat.out("c2");
    assert!(again.starts_with("1|exit 0\n"), "{again}");
    assert!(again.len() > 12_000, "{}", again.len());
    assert!(again.contains("|def handler_0539(request)"), "{again}");
    let inside = chat.out("c3");
    assert!(
        inside.ends_with(":3:def handler_0001(request): return process(request, 0001)"),
        "{inside}"
    );
    assert_eq!(
        chat.out("c4"),
        "big.py:3:def handler_0002(request): return process(request, 0002)"
    );
    assert_eq!(summary_calls(&chat), 1);
}

#[test]
fn no_read_or_search_tool_is_summarized() {
    let chat = Chat::new("reads-tools", &[]);
    let body = "row\n".repeat(4_000);
    let compact = |tool: &str| {
        crate::compact::maybe_compact_tool_output(
            &chat.cfg,
            &chat.ws,
            &chat.id,
            chat.model.as_ref(),
            &CancelToken::new(),
            "grok-4.7",
            None,
            "c1",
            tool,
            &body,
        )
        .unwrap()
    };
    for tool in ["read_file", "grep", "glob", "list_dir"] {
        assert_eq!(
            compact(tool),
            crate::compact::ToolOutputCompactOutcome::Unchanged,
            "{tool}"
        );
    }
    assert_eq!(summary_calls(&chat), 0);
    assert!(matches!(
        compact("run_terminal_command"),
        crate::compact::ToolOutputCompactOutcome::Replaced { .. }
    ));
    assert_eq!(summary_calls(&chat), 1);
}
