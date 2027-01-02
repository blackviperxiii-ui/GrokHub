//! A scripted `NativeEngine` in a bound project chat, shared by the tests of
//! when a coding turn may end.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nyx_core::wire::{AcpEvent, PlanTrigger};
use serde_json::{json, Value};

use crate::route::local::LocalRuntime;
use crate::{
    AuthKind, CancelToken, ClientError, Engine, EngineParts, FunctionCall, Gate, HaltCheck,
    InputItem, ModelClient, NativeEngine, PermMode, ResponsesRequest, SteerQueue, StreamEvent,
    TurnOutput,
};

pub(crate) const REPLY: &str = "Add now sums its two arguments.";

pub(crate) const GO_REPO: &[(&str, &str)] = &[
    ("go.mod", "module ex\n\ngo 1.21\n"),
    ("a.go", "package ex\n\nfunc Add(a, b int) int { return a - b }\n"),
    (
        "a_test.go",
        "package ex\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tif Add(2, 3) != 5 {\n\t\tt.Fatal(\"bad\")\n\t}\n}\n",
    ),
];

pub(crate) type Step = (&'static str, Value);

pub(crate) fn read(path: &str) -> Step {
    ("read_file", json!({ "target_file": path }))
}

pub(crate) fn fix() -> Step {
    (
        "search_replace",
        json!({ "file_path": "a.go", "old_string": "a - b", "new_string": "a + b" }),
    )
}

pub(crate) fn sh(command: &str) -> Step {
    ("run_terminal_command", json!({ "command": command }))
}

/// One tool call per model call, then the same reply every time.
#[derive(Default)]
pub(crate) struct Script {
    steps: Mutex<VecDeque<Step>>,
    reply: Mutex<String>,
    seen: Mutex<Vec<Vec<InputItem>>>,
    tools: Mutex<Vec<Value>>,
    lead: Mutex<String>,
    helper: Mutex<VecDeque<Step>>,
    helper_calls: Mutex<usize>,
}

impl Script {
    fn answer(&self, req: &ResponsesRequest) -> TurnOutput {
        if crate::judge::is_judge_request(req) {
            return TurnOutput {
                text: crate::judge::passing_verdict(req),
                ..Default::default()
            };
        }
        let lead = self.lead.lock().unwrap().clone();
        if req.conversation_id.starts_with(&format!("{lead}/")) {
            let mut calls = self.helper_calls.lock().unwrap();
            *calls += 1;
            return match self.helper.lock().unwrap().pop_front() {
                Some((name, args)) => TurnOutput {
                    calls: vec![FunctionCall {
                        call_id: format!("help_{calls}"),
                        name: name.into(),
                        arguments: args.to_string(),
                    }],
                    ..Default::default()
                },
                None => TurnOutput {
                    text: "Helper finished.".into(),
                    ..Default::default()
                },
            };
        }
        let mut seen = self.seen.lock().unwrap();
        seen.push(req.input.clone());
        if seen.len() == 1 {
            *self.tools.lock().unwrap() = req.tools.clone();
        }
        match self.steps.lock().unwrap().pop_front() {
            // An empty name replies once and goes on with the steps after.
            Some(("", _)) => TurnOutput {
                text: self.reply.lock().unwrap().clone(),
                ..Default::default()
            },
            Some((name, args)) => TurnOutput {
                calls: vec![FunctionCall {
                    call_id: format!("call_{}", seen.len()),
                    name: name.into(),
                    arguments: args.to_string(),
                }],
                ..Default::default()
            },
            None => TurnOutput {
                text: self.reply.lock().unwrap().clone(),
                ..Default::default()
            },
        }
    }
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let out = self.answer(req);
        if !out.text.is_empty() {
            sink(StreamEvent::TextDelta(out.text.clone()));
        }
        Ok(out)
    }
}

impl LocalRuntime for Script {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({"label": labels.first().copied().unwrap_or("routine"), "score": 1.0}))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({"summary": "noted"}))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({"d": 0.2}))
    }
    fn context_tokens(&self) -> Option<u64> {
        Some(65_536)
    }
    fn chat_tools(&self, req: &ResponsesRequest, _: &CancelToken) -> Result<TurnOutput, String> {
        Ok(self.answer(req))
    }
}

struct Never;
impl HaltCheck for Never {
    fn halted(&self) -> bool {
        false
    }
}

/// What one turn did.
#[derive(Debug)]
pub(crate) struct Turn {
    pub(crate) calls: usize,
    pub(crate) notes: Vec<String>,
    pub(crate) outputs: Vec<String>,
    pub(crate) reply: String,
    pub(crate) findings: usize,
    pub(crate) stop: String,
    /// Everything the first model call was sent.
    pub(crate) context: String,
}

impl Turn {
    pub(crate) fn noted(&self, text: &str) -> bool {
        self.notes.iter().any(|n| n.contains(text))
    }
}

pub(crate) struct Chat {
    pub(crate) id: String,
    pub(crate) ws: PathBuf,
    root: PathBuf,
    script: Arc<Script>,
    pub(crate) engine: NativeEngine,
    _cfg: crate::perm::ConfigGuard,
    _online: nyx_core::offline::ForceGuard,
    _local: Option<crate::route::local::ForceOn>,
}

impl Chat {
    /// A user-started chat with `files` in its bound project.
    pub(crate) fn project(tag: &str, files: &[(&str, &str)]) -> Self {
        Self::open(tag, files, true, false)
    }

    pub(crate) fn local(tag: &str, files: &[(&str, &str)]) -> Self {
        Self::open(tag, files, true, true)
    }

    pub(crate) fn plain(tag: &str, files: &[(&str, &str)]) -> Self {
        Self::open(tag, files, false, false)
    }

    fn open(tag: &str, files: &[(&str, &str)], project: bool, local: bool) -> Self {
        let root = nyx_core::test_support::shell::tmp_dir(tag);
        let (ws, cfg) = (root.join("ws"), root.join("cfg"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        for (path, text) in files {
            put(&ws, path, text);
        }
        let guard = crate::perm::ConfigGuard::set(&cfg);
        let online = nyx_core::offline::force_for_thread(false);
        let id = format!("{tag}-{}", std::process::id());
        if project {
            crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
            crate::code_guard::set_project_chat(&id, true);
        }
        let script = Arc::new(Script::default());
        *script.lead.lock().unwrap() = id.clone();
        let (client, model, forced): (Arc<dyn ModelClient + Send + Sync>, _, _) = if local {
            (
                Arc::new(Script::default()),
                "local:qwen3-coder-30b-a3b",
                Some(crate::route::local::ForceOn::with(Some(script.clone()))),
            )
        } else {
            (script.clone(), "grok-4.7", None)
        };
        let mut engine = NativeEngine::new(EngineParts {
            client,
            workspace: ws.clone(),
            model: model.into(),
            effort: None,
            system: "You help.".into(),
            conversation_id: id.clone(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 24,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(Never),
            gate: Gate {
                mode: PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: Arc::new(crate::gate::NoCards),
        });
        engine.set_context_length(65_536);
        engine.set_plan_ctx(crate::plan_run::PlanRunCtx::user(PlanTrigger::Composer));
        Self {
            id,
            ws,
            root,
            script,
            engine,
            _cfg: guard,
            _online: online,
            _local: forced,
        }
    }

    /// The schema of tool `name` the last turn offered.
    pub(crate) fn offered(&self, name: &str) -> Value {
        let tools = self.script.tools.lock().unwrap();
        tools
            .iter()
            .map(|t| t.get("function").unwrap_or(t))
            .find(|t| t["name"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The steps a helper of this chat takes.
    pub(crate) fn helper(&self, steps: Vec<Step>) {
        *self.script.helper.lock().unwrap() = steps.into();
    }

    pub(crate) fn helper_calls(&self) -> usize {
        *self.script.helper_calls.lock().unwrap()
    }

    pub(crate) fn turn(&mut self, ask: &str, steps: Vec<Step>) -> Turn {
        self.turn_saying(ask, steps, REPLY)
    }

    pub(crate) fn turn_saying(&mut self, ask: &str, steps: Vec<Step>, reply: &str) -> Turn {
        *self.script.steps.lock().unwrap() = steps.into();
        *self.script.reply.lock().unwrap() = reply.into();
        self.script.seen.lock().unwrap().clear();
        let mut turn = Turn {
            calls: 0,
            notes: Vec::new(),
            outputs: Vec::new(),
            reply: String::new(),
            findings: 0,
            stop: String::new(),
            context: String::new(),
        };
        self.engine
            .prompt(ask, None, &mut |ev| match ev {
                AcpEvent::Text(t) => turn.reply.push_str(&t),
                AcpEvent::DraftDropped => turn.reply.clear(),
                AcpEvent::TextReplace { text, .. } => turn.reply = text,
                AcpEvent::Findings(_) => turn.findings += 1,
                AcpEvent::Done { stop_reason, .. } => turn.stop = stop_reason,
                _ => {}
            })
            .unwrap();
        let seen = self.script.seen.lock().unwrap();
        turn.calls = seen.len();
        if let Some(first) = seen.first() {
            turn.context = first
                .iter()
                .map(crate::compact::message_text)
                .collect::<Vec<_>>()
                .join("\n");
        }
        if let Some(last) = seen.last() {
            let from = seen[0].len().saturating_sub(1).min(last.len());
            for item in &last[from..] {
                if crate::compact::is_app_note(item) {
                    turn.notes.push(crate::compact::message_text(item));
                } else if let InputItem::FunctionCallOutput { output, .. } = item {
                    turn.outputs.push(output.clone());
                }
            }
        }
        turn
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        crate::code_guard::set(&self.id, None);
        crate::code_guard::set_project_chat(&self.id, false);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn put(ws: &Path, path: &str, text: &str) {
    let file = ws.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// A stand-in `go` first on `PATH`. Its tests pass once `a.go` in the
/// folder it runs in no longer subtracts.
pub(crate) struct FakeGo {
    dir: PathBuf,
    prev: Option<OsString>,
}

impl FakeGo {
    pub(crate) fn install(tag: &str) -> Self {
        let dir = nyx_core::test_support::shell::tmp_dir(&format!("{tag}-bin"));
        let log = dir.join("runs.txt");
        let log = log.display();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let body = format!(
                "#!/bin/sh\necho \"$*\" >> '{log}'\nif grep -q 'a - b' a.go 2>/dev/null; then\n  printf -- '--- FAIL: TestAdd (0.00s)\\nFAIL\\nex\\t0.002s\\n'\n  exit 1\nfi\nprintf 'ok  \\tex\\t0.002s\\n'\n"
            );
            let bin = dir.join("go");
            std::fs::write(&bin, body).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            let body = format!(
                "@echo off\r\necho %* >> \"{log}\"\r\nfindstr /c:\"a - b\" a.go >nul 2>&1\r\nif %errorlevel%==0 (\r\n  echo(--- FAIL: TestAdd\r\n  echo FAIL\r\n  exit /b 1\r\n)\r\necho(ok  ex 0.002s\r\nexit /b 0\r\n"
            );
            std::fs::write(dir.join("go.cmd"), body).unwrap();
        }
        let prev = std::env::var_os("PATH");
        let mut dirs = vec![dir.clone()];
        if let Some(prev) = &prev {
            dirs.extend(std::env::split_paths(prev));
        }
        unsafe { std::env::set_var("PATH", std::env::join_paths(dirs).unwrap()) };
        Self { dir, prev }
    }

    /// Each `go` call so far, one per line.
    pub(crate) fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("runs.txt"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .collect()
    }
}

impl Drop for FakeGo {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => unsafe { std::env::set_var("PATH", v) },
            None => unsafe { std::env::remove_var("PATH") },
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A stand-in program first on `PATH`, running the `sh` body given. Each
/// call's arguments are logged.
#[cfg(unix)]
pub(crate) struct FakeBin(FakeGo);

#[cfg(unix)]
impl FakeBin {
    pub(crate) fn install(tag: &str, name: &str, body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let fake = FakeGo::install(tag);
        let log = fake.dir.join("runs.txt").display().to_string();
        let bin = fake.dir.join(name);
        std::fs::write(&bin, format!("#!/bin/sh\necho \"$*\" >> '{log}'\n{body}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(fake)
    }

    pub(crate) fn runs(&self) -> Vec<String> {
        self.0.runs()
    }
}

pub(crate) fn edit(path: &str, old: &str, new: &str) -> Step {
    (
        "search_replace",
        json!({ "file_path": path, "old_string": old, "new_string": new }),
    )
}

/// Answers automatic checks on this thread and records their commands.
pub(crate) struct Checks {
    seen: Arc<Mutex<Vec<String>>>,
    _guard: crate::edit_verify::TestRunnerGuard,
}

impl Checks {
    pub(crate) fn answer(
        mut f: impl FnMut(&str) -> crate::tools::ToolOutput + Send + 'static,
    ) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let guard = crate::edit_verify::TestRunnerGuard::set(move |_, cmd| {
            log.lock().unwrap().push(cmd.command.clone());
            f(&cmd.command)
        });
        Self {
            seen,
            _guard: guard,
        }
    }

    pub(crate) fn pass() -> Self {
        Self::answer(|_| crate::tools::ToolOutput::ok("exit 0\n1 passed"))
    }

    pub(crate) fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}
