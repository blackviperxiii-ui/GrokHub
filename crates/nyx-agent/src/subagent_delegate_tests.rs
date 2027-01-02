//! Plain prompts, dependencies and repository agents in a project chat.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::checkpoint::project_turn_tests::{put, FakeGo};
use crate::perm::ConfigGuard;
use crate::work::test_support::{git_repo, scratch};
use crate::{
    AuthKind, CancelToken, Engine, EngineParts, FunctionCall, Gate, HaltCheck, InputItem,
    ModelClient, NativeEngine, NoCards, PermMode, ResponsesRequest, SteerQueue, StreamEvent,
    TurnOutput,
};

const ASK: &str = "Use a helper to look into the build";
const READ: &str = "get_command_or_subagent_output";

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

type Step = (&'static str, Value);

fn spawn(args: Value) -> Step {
    ("spawn_subagent", args)
}

fn read(id: &str) -> Step {
    (READ, json!({"task_id": id, "timeout_ms": 30000}))
}

fn write(path: &str, content: &str) -> Step {
    ("write", json!({"path": path, "content": content}))
}

#[derive(Default)]
struct Helper {
    steps: VecDeque<Step>,
    /// What its first request held.
    first: String,
    tools: Vec<String>,
    outputs: Vec<String>,
    calls: usize,
}

#[derive(Default)]
struct Script {
    lead: VecDeque<Step>,
    helpers: HashMap<String, Helper>,
    /// Helpers in the order they first called the model.
    order: Vec<String>,
    /// A helper held until the lead has made this many calls.
    hold: Option<(String, usize)>,
    lead_calls: usize,
    lead_outputs: Vec<String>,
    lead_tools: String,
    judged: Vec<String>,
    calls: u32,
}

struct Fake {
    id: String,
    script: Mutex<Script>,
}

fn say(text: &str, sink: &mut dyn FnMut(StreamEvent)) -> TurnOutput {
    sink(StreamEvent::TextDelta(text.into()));
    TurnOutput {
        text: text.into(),
        ..Default::default()
    }
}

fn outputs(req: &ResponsesRequest) -> Vec<String> {
    req.input
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect()
}

fn words(req: &ResponsesRequest) -> String {
    req.input
        .iter()
        .map(crate::compact::message_text)
        .collect::<Vec<_>>()
        .join("\n")
}

impl ModelClient for Fake {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, crate::ClientError> {
        if crate::judge::is_judge_request(req) {
            self.script.lock().unwrap().judged.push(words(req));
            return Ok(TurnOutput {
                text: crate::judge::passing_verdict(req),
                ..Default::default()
            });
        }
        if req.tools.is_empty() || req.text_format.is_some() {
            return Ok(say("Summary.", sink));
        }
        let child = req
            .conversation_id
            .strip_prefix(&format!("{}/", self.id))
            .map(str::to_string);
        if let Some(child) = &child {
            let until = Instant::now() + Duration::from_secs(20);
            loop {
                let script = self.script.lock().unwrap();
                match &script.hold {
                    Some((held, calls))
                        if held == child
                            && script.lead_calls < *calls
                            && Instant::now() < until =>
                    {
                        drop(script);
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => break,
                }
            }
        }
        let mut guard = self.script.lock().unwrap();
        let script = &mut *guard;
        script.calls += 1;
        let step = match &child {
            None => {
                script.lead_calls += 1;
                script.lead_outputs = outputs(req);
                script.lead_tools = serde_json::to_string(&req.tools).unwrap();
                script.lead.pop_front()
            }
            Some(child) => {
                let helper = script.helpers.entry(child.clone()).or_default();
                if !script.order.contains(child) {
                    script.order.push(child.clone());
                    helper.first = words(req);
                    helper.tools = req
                        .tools
                        .iter()
                        .filter_map(|t| t.get("name")?.as_str().map(str::to_string))
                        .collect();
                }
                helper.outputs = outputs(req);
                helper.calls += 1;
                helper.steps.pop_front()
            }
        };
        if let Some((name, args)) = step {
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: format!("call_{}", script.calls),
                    name: name.into(),
                    arguments: args.to_string(),
                }],
                ..Default::default()
            });
        }
        match child {
            Some(child) => Ok(say(&format!("Helper {child} finished the task."), sink)),
            None => Ok(say("That covers it.", sink)),
        }
    }
}

struct Chat {
    base: PathBuf,
    project: PathBuf,
    id: String,
    fake: Arc<Fake>,
    engine: NativeEngine,
    _config: ConfigGuard,
}

impl Chat {
    fn new(tag: &str, lead: Vec<Step>) -> Self {
        let base = scratch(tag);
        let config = ConfigGuard::set(base.join("cfg"));
        let project = base.join("my-app");
        std::fs::create_dir_all(&project).unwrap();
        git_repo(&project);
        let id = format!("delegate-{tag}-{}", std::process::id());
        crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
        crate::code_guard::set_project_chat(&id, true);
        crate::subagent_policy::pin_size(&id, crate::route::sizing::TaskSize::Long);
        let fake = Arc::new(Fake {
            id: id.clone(),
            script: Mutex::new(Script {
                lead: lead.into(),
                ..Default::default()
            }),
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: fake.clone(),
            workspace: project.clone(),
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
            project,
            id,
            fake,
            engine,
            _config: config,
        }
    }

    fn helper(&self, id: &str, steps: Vec<Step>) {
        let mut script = self.fake.script.lock().unwrap();
        script.helpers.entry(id.into()).or_default().steps = steps.into();
    }

    fn hold(&self, id: &str, calls: usize) {
        self.fake.script.lock().unwrap().hold = Some((id.into(), calls));
    }

    fn turn(&mut self) -> Vec<String> {
        self.engine.prompt(ASK, None, &mut |_| {}).unwrap();
        self.fake.script.lock().unwrap().lead_outputs.clone()
    }

    fn offered(&self) -> String {
        self.fake.script.lock().unwrap().lead_tools.clone()
    }

    fn order(&self) -> Vec<String> {
        self.fake.script.lock().unwrap().order.clone()
    }

    fn first(&self, id: &str) -> String {
        let script = self.fake.script.lock().unwrap();
        script
            .helpers
            .get(id)
            .map(|h| h.first.clone())
            .unwrap_or_default()
    }

    fn tools(&self, id: &str) -> Vec<String> {
        self.fake.script.lock().unwrap().helpers[id].tools.clone()
    }

    fn rows(&self) -> Vec<(String, String, String)> {
        crate::session_tools::todos_for(&self.id)
            .into_iter()
            .map(|r| (r.id, r.status, r.worker.unwrap_or_default()))
            .collect()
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

fn block(output: &str) -> Value {
    let line = output
        .lines()
        .find_map(|line| line.strip_prefix("result block: "))
        .unwrap_or_else(|| panic!("no result block in {output}"));
    serde_json::from_str(line).unwrap()
}

fn row(id: &str, status: &str, worker: &str) -> (String, String, String) {
    (id.into(), status.into(), worker.into())
}

fn go_project(chat: &Chat) {
    put(&chat.project, "go.mod", "module ex\n\ngo 1.22\n");
    put(
        &chat.project,
        "a.go",
        "package ex\n\nfunc Add(a, b int) int { return a - b }\n",
    );
    put(
        &chat.project,
        "a_test.go",
        "package ex\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { Add(1, 2) }\n",
    );
}

fn edit(from: &str, to: &str) -> Step {
    (
        "search_replace",
        json!({"file_path": "a.go", "old_string": from, "new_string": to}),
    )
}

#[test]
fn a_plain_prompt_starts_a_helper_whose_change_passes_the_projects_tests() {
    let _go = FakeGo::install("delegate-go");
    let task = json!({"type": "general", "description": "fix add", "prompt": "Fix Add in a.go"});
    let mut chat = Chat::new("plain", vec![spawn(task)]);
    go_project(&chat);
    chat.helper("s1", vec![edit("a - b", "a + b")]);
    let out = chat.turn();
    assert!(chat
        .offered()
        .contains("Required: goal; the rest is filled in."));
    let first = chat.first("s1");
    assert!(
        first.contains("Work order: fix add\nGoal: Fix Add in a.go\nFiles:\n- a.go"),
        "{first}\n{out:?}"
    );
    assert!(first.contains("`go test ./...` exits 0"), "{first}");
    let block = block(&out[0]);
    assert_eq!(block["status"], "done");
    assert_eq!(block["verification"]["verified"], true, "{block}");
    let check = block["verification"]["checks"][0]["check"]
        .as_str()
        .unwrap();
    assert!(check.starts_with("`go test"), "{check}");
    assert_eq!(chat.rows(), [row("order-s1", "completed", "s1")]);
    let rows = crate::session_tools::todos_for(&chat.id);
    assert_eq!(rows[0].verification.as_ref().unwrap().checks, [check]);
}

#[test]
fn a_filled_orders_passing_check_counts_for_the_lead() {
    let go = FakeGo::install("delegate-go3");
    let task = json!({"prompt": "Look at Add in a.go"});
    let close = json!({"merge": true, "todos": [{"id": "t", "content": "tests pass", "status": "completed", "findings": ["tests passed"]}]});
    let mut chat = Chat::new("credit", vec![spawn(task), ("todo_write", close)]);
    go_project(&chat);
    chat.helper("s1", vec![edit("a - b", "a + b")]);
    chat.engine
        .prompt(
            "Use a subagent to fix the bug in a.go so the tests pass.",
            None,
            &mut |_| {},
        )
        .unwrap();
    let script = chat.fake.script.lock().unwrap();
    let out = &script.lead_outputs;
    assert_eq!(block(&out[0])["verification"]["verified"], true, "{out:?}");
    assert!(!out[0].contains("unchecked:"), "{out:?}");
    assert!(out[1].contains("[completed] t"), "{out:?}");
    assert_eq!(go.runs(), ["test ./..."], "{out:?}");
    assert_eq!(
        (script.helpers["s1"].calls, script.lead_calls),
        (2, 3),
        "{out:?}"
    );
}

#[test]
fn a_filled_order_whose_tests_fail_is_not_verified() {
    let _go = FakeGo::install("delegate-go2");
    let task = json!({"prompt": "Fix Add in a.go"});
    let mut chat = Chat::new("again", vec![spawn(task)]);
    go_project(&chat);
    chat.helper("s1", vec![edit("a - b", "a - b - 0")]);
    let out = chat.turn();
    let block = block(&out[0]);
    assert_eq!(block["verification"]["verified"], false, "{block}");
    assert!(
        out[0].contains("NOT VERIFIED: Fix Add in a.go"),
        "{}",
        out[0]
    );
    assert_eq!(chat.rows(), [row("order-s1", "failed", "s1")]);
}

#[test]
fn a_plain_question_is_judged_with_what_the_helper_read() {
    let task = json!({"type": "general", "prompt": "Find out what README says"});
    let mut chat = Chat::new("judged", vec![spawn(task)]);
    put(&chat.project, "README", "readme-body-3310\n");
    chat.helper("s1", vec![("read_file", json!({"target_file": "README"}))]);
    let out = chat.turn();
    let block = block(&out[0]);
    assert_eq!(block["verification"]["verified"], true, "{block}");
    assert_eq!(
        block["verification"]["checks"][0]["check"],
        "a reviewer agrees: The helper carried out this task and its reply reports the \
         outcome: Find out what README says"
    );
    let judged = chat.fake.script.lock().unwrap().judged.join("\n");
    assert!(
        judged.contains("Read and search calls that worked: 1: README"),
        "{judged}"
    );
    assert!(judged.contains("readme-body-3310"), "{judged}");
}

#[test]
fn a_partial_order_is_filled_in_and_takes_its_plan_row() {
    let task = json!({
        "description": "task-1: write notes",
        "work_order": {"goal": "Write notes.txt", "constraints": ["keep it short"]}
    });
    let plan =
        json!({"todos": [{"id": "task-1", "content": "Write the notes", "status": "pending"}]});
    let mut chat = Chat::new("partial", vec![("todo_write", plan), spawn(task)]);
    chat.helper("s1", vec![write("notes.txt", "hello\n")]);
    let out = chat.turn();
    assert!(chat.first("s1").contains("Constraints:\n- keep it short"));
    assert_eq!(block(&out[1])["report"]["format"], "markdown");
    assert_eq!(chat.rows(), [row("task-1", "completed", "s1")]);
}

#[test]
fn a_dependent_order_starts_after_its_predecessor() {
    let one = json!({"description": "one", "prompt": "Write one.txt", "background": true});
    let two = json!({
        "background": true,
        "work_order": {"goal": "Write two.txt", "depends_on": ["one"]}
    });
    let mut chat = Chat::new("after", vec![spawn(one), spawn(two), read("s2")]);
    chat.hold("s1", 3);
    chat.helper("s1", vec![write("one.txt", "from-one\n")]);
    chat.helper("s2", vec![("read_file", json!({"target_file": "one.txt"}))]);
    let out = chat.turn();
    assert!(
        out[1].contains("task id: s2\nstatus: running\nwaits for: s1"),
        "{}",
        out[1]
    );
    assert_eq!(chat.order(), ["s1", "s2"]);
    let seen = chat.fake.script.lock().unwrap().helpers["s2"]
        .outputs
        .join("\n");
    assert!(seen.contains("from-one"), "{seen}");
    assert_eq!(block(&out[2])["status"], "done");
}

#[test]
fn a_dependent_worktree_helper_sees_its_predecessors_work() {
    let one = json!({"prompt": "Write one.txt", "background": true});
    let two = json!({
        "prompt": "Write two.txt",
        "isolation": "worktree",
        "work_order": {"depends_on": ["s1"]}
    });
    let mut chat = Chat::new("tree", vec![spawn(one), spawn(two)]);
    chat.hold("s1", 2);
    chat.helper("s1", vec![write("one.txt", "from-one\n")]);
    chat.helper(
        "s2",
        vec![
            ("read_file", json!({"target_file": "one.txt"})),
            write("two.txt", "two\n"),
        ],
    );
    let out = chat.turn();
    let seen = chat.fake.script.lock().unwrap().helpers["s2"]
        .outputs
        .join("\n");
    assert!(seen.contains("from-one"), "{seen}\n{out:?}");
    assert!(out[1].contains("ready to merge: 1 file"), "{}", out[1]);
    assert!(!chat.project.join("two.txt").exists());
}

#[test]
fn a_dependent_order_is_cancelled_when_its_predecessor_fails() {
    let one = json!({
        "background": true,
        "work_order": {
            "goal": "Write one.txt",
            "tier": "strong",
            "target": {"writes": ["one.txt"]},
            "acceptance": [{"kind": "file", "path": "never.txt"}],
            "report": {"format": "plain"}
        }
    });
    let two = json!({
        "background": true,
        "work_order": {"goal": "Write two.txt", "depends_on": ["s1"]}
    });
    let three = json!({"work_order": {"goal": "Write three.txt", "depends_on": ["s2"]}});
    let mut chat = Chat::new(
        "fails",
        vec![spawn(one), spawn(two), read("s2"), spawn(three)],
    );
    chat.hold("s1", 3);
    let out = chat.turn();
    assert!(
        out[2].contains("Cancelled before it started: it depends on s1, which failed its checks."),
        "{}",
        out[2]
    );
    assert_eq!(block(&out[2])["status"], "stopped");
    assert!(
        out[3].contains("Cancelled before it started: it depends on s2, which was cancelled."),
        "{}",
        out[3]
    );
    assert_eq!(chat.order(), ["s1"]);
    assert_eq!(
        chat.rows(),
        [
            row("order-s1", "failed", "s1"),
            row("order-s2", "cancelled", "s2"),
            row("order-s3", "cancelled", "s3"),
        ]
    );
}

#[test]
fn an_unknown_dependency_starts_nothing() {
    let task = json!({"work_order": {"goal": "Write two.txt", "depends_on": ["s9"]}});
    let mut chat = Chat::new("unknown", vec![spawn(task)]);
    let out = chat.turn();
    assert!(
        out[0].contains("depends_on names `s9`, and no helper or task here has that id or title."),
        "{}",
        out[0]
    );
    assert!(chat.order().is_empty());
}

#[test]
fn a_repo_agents_instructions_and_tools_reach_the_helper() {
    let mut chat = Chat::new(
        "agents",
        vec![
            spawn(json!({"subagent_type": "doc-writer", "prompt": "Write notes.txt"})),
            spawn(json!({"type": "scout", "prompt": "Find the entry point"})),
        ],
    );
    put(
        &chat.project,
        ".claude/agents/doc-writer.md",
        "---\nname: doc-writer\ndescription: Writes docs\ntools: Read, Write, Bash(git log:*)\nmodel: inherit\n---\n\nAlways cite DOC-RULE-5521.\n",
    );
    put(
        &chat.project,
        ".claude/agents/scout.md",
        "---\nname: scout\n---\nSHADOWED-RULE\n",
    );
    put(
        &chat.project,
        ".nyxagent/agents/scout.md",
        "---\nname: scout\ndescription: >\n  Scouts the\n  code\ntools:\n  - read_file\n  - grep\n---\nScout with SCOUT-RULE-6632.\n",
    );
    let out = chat.turn();
    assert!(
        chat.first("s1").contains("Always cite DOC-RULE-5521."),
        "{out:?}"
    );
    let tools = chat.tools("s1");
    assert!(tools.iter().any(|t| t == "write"), "{tools:?}");
    assert!(
        tools.iter().any(|t| t == "run_terminal_command"),
        "{tools:?}"
    );
    assert!(!tools.iter().any(|t| t == "grep"), "{tools:?}");
    assert_eq!(block(&out[0])["verification"]["verified"], true);
    let scout = chat.first("s2");
    assert!(scout.contains("Scout with SCOUT-RULE-6632."), "{scout}");
    assert!(!scout.contains("SHADOWED-RULE"), "{scout}");
    assert!(!chat.tools("s2").iter().any(|t| t == "write"));
    let system = crate::system_prompt_parts("", "", &chat.project);
    assert!(
        system.contains("- doc-writer: Writes docs\n- scout: Scouts the code\n</repo-agents>"),
        "{system}"
    );
}

#[test]
fn a_chat_without_a_project_keeps_plain_prompts_as_they_were() {
    let task = json!({"type": "general", "prompt": "Look into the build"});
    let mut chat = Chat::new("outside", vec![spawn(task)]);
    crate::code_guard::set(&chat.id, None);
    crate::code_guard::set_project_chat(&chat.id, false);
    let out = chat.turn();
    assert!(
        out[0].contains("Helper s1 finished the task."),
        "{}",
        out[0]
    );
    assert!(!out[0].contains("result block:"), "{}", out[0]);
    assert!(chat.offered().contains("Required: goal, acceptance"));
}
