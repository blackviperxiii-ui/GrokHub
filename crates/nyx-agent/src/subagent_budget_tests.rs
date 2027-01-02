//! Helper budgets that grow with progress, and worktrees that can run the
//! project's tests.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::checkpoint::project_turn_tests::put;
use crate::perm::ConfigGuard;
use crate::work::test_support::{git_repo, scratch};
use crate::work::{By, Work, WorkState};
use crate::{
    AuthKind, CancelToken, Engine, EngineParts, FunctionCall, Gate, HaltCheck, InputItem,
    ModelClient, NativeEngine, NoCards, PermMode, ResponsesRequest, SteerQueue, StreamEvent,
    TurnOutput,
};

const ASK: &str = "Use a helper to look into the build";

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

fn read(path: &str) -> Step {
    ("read_file", json!({"target_file": path}))
}

fn sh(command: &str) -> Step {
    ("run_terminal_command", json!({"command": command}))
}

fn write(path: &str, content: &str) -> Step {
    ("write", json!({"path": path, "content": content}))
}

#[derive(Default)]
struct Helper {
    steps: VecDeque<Step>,
    calls: usize,
    outputs: Vec<String>,
}

#[derive(Default)]
struct Script {
    lead: VecDeque<Step>,
    helpers: HashMap<String, Helper>,
    lead_outputs: Vec<String>,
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
        let child = req
            .conversation_id
            .strip_prefix(&format!("{}/", self.id))
            .map(str::to_string);
        let mut guard = self.script.lock().unwrap();
        let script = &mut *guard;
        script.calls += 1;
        let step = match &child {
            None => {
                script.lead_outputs = outputs(req);
                script.lead.pop_front()
            }
            Some(child) => {
                let helper = script.helpers.entry(child.clone()).or_default();
                helper.calls += 1;
                helper.outputs = outputs(req);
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
        let id = format!("sized-{tag}-{}", std::process::id());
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

    fn turn(&mut self) -> Vec<String> {
        self.engine.prompt(ASK, None, &mut |_| {}).unwrap();
        self.fake.script.lock().unwrap().lead_outputs.clone()
    }

    fn calls(&self, id: &str) -> usize {
        self.fake.script.lock().unwrap().helpers[id].calls
    }

    fn seen(&self, id: &str) -> Vec<String> {
        self.fake.script.lock().unwrap().helpers[id].outputs.clone()
    }

    fn work(&self, task: &str) -> Work {
        crate::work::work_for(&self.id)
            .unwrap()
            .into_iter()
            .find(|w| w.task == task)
            .expect("the helper's work is recorded")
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

fn task() -> Step {
    spawn(json!({"type": "general", "prompt": "Look through the notes"}))
}

fn in_tree(prompt: &str) -> Step {
    spawn(json!({"type": "general", "prompt": prompt, "isolation": "worktree"}))
}

fn notes(chat: &Chat, count: usize) {
    for i in 0..count {
        put(
            &chat.project,
            &format!("notes/n{i}.txt"),
            &format!("note number {i}\n"),
        );
    }
}

/// `fresh` new reads, then steps of which only one in five reads anything new.
fn fading(chat: &Chat, fresh: usize) -> Vec<Step> {
    notes(chat, fresh + 20);
    let new = |i: usize| read(&format!("notes/n{i}.txt"));
    let mut steps: Vec<Step> = (0..fresh).map(new).collect();
    steps.extend((0..60).map(|i| match i % 5 {
        4 => new(fresh + i / 5),
        _ => read(&format!("missing/m{i}.txt")),
    }));
    steps
}

#[test]
fn a_helper_that_makes_progress_goes_past_forty_turns() {
    let mut chat = Chat::new("grows", vec![task()]);
    notes(&chat, 70);
    chat.helper(
        "s1",
        (0..70).map(|i| read(&format!("notes/n{i}.txt"))).collect(),
    );
    let out = chat.turn();
    assert_eq!(chat.calls("s1"), 71, "{}", out[0]);
    assert!(out[0].contains("status: done"), "{}", out[0]);
}

#[test]
fn a_helper_that_stopped_making_progress_stops_at_forty_turns() {
    let mut chat = Chat::new("idle", vec![task()]);
    let steps = fading(&chat, 28);
    chat.helper("s1", steps);
    let out = chat.turn();
    assert_eq!(chat.calls("s1"), 40, "{}", out[0]);
    assert!(out[0].contains("status: partial"), "{}", out[0]);
}

#[test]
fn a_large_order_starts_with_more_turns() {
    let order = json!({"work_order": {"goal": "Look through the notes", "size": "large"}});
    let mut chat = Chat::new("large", vec![spawn(order)]);
    let steps = fading(&chat, 68);
    chat.helper("s1", steps);
    let out = chat.turn();
    assert_eq!(chat.calls("s1"), 80, "{}", out[0]);
}

#[test]
fn a_repo_agents_own_turn_limit_holds() {
    let mut chat = Chat::new(
        "own",
        vec![spawn(json!({"type": "brief", "prompt": "Look"}))],
    );
    put(
        &chat.project,
        ".nyxagent/agents/brief.md",
        "---\nname: brief\nmaxTurns: 12\n---\nBe brief.\n",
    );
    notes(&chat, 30);
    chat.helper(
        "s1",
        (0..30).map(|i| read(&format!("notes/n{i}.txt"))).collect(),
    );
    let out = chat.turn();
    assert_eq!(chat.calls("s1"), 12, "{}", out[0]);
}

fn node_project(chat: &Chat) {
    put(&chat.project, ".gitignore", "node_modules/\n");
    put(
        &chat.project,
        "package.json",
        r#"{"name":"my-app","version":"1.0.0","scripts":{"test":"node check.js"}}"#,
    );
    put(
        &chat.project,
        "check.js",
        "console.log(require('dep').greeting + ' from ' + require('./src.js'));\n",
    );
    put(&chat.project, "src.js", "module.exports = 'old';\n");
    put(
        &chat.project,
        "node_modules/dep/index.js",
        "module.exports = {greeting: 'DEP-GREETING'};\n",
    );
}

fn has_npm() -> bool {
    std::process::Command::new(if cfg!(windows) { "npm.cmd" } else { "npm" })
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn npm_test_runs_in_a_fresh_worktree_and_the_merge_holds_no_dependencies() {
    let mut chat = Chat::new("npm", vec![in_tree("Change src.js")]);
    node_project(&chat);
    let mut steps = vec![
        write("src.js", "module.exports = 'new';\n"),
        read("node_modules/dep/index.js"),
    ];
    let npm = has_npm();
    if npm {
        steps.push(sh("npm test"));
    }
    chat.helper("s1", steps);
    let out = chat.turn();
    let seen = chat.seen("s1");
    assert!(seen[1].contains("DEP-GREETING"), "{seen:?}");
    if npm {
        assert!(seen[2].contains("DEP-GREETING from new"), "{seen:?}");
    }
    assert!(out[0].contains("ready to merge: 1 file"), "{}", out[0]);
    let work = chat.work("s1");
    assert_eq!(work.files, ["src.js"]);
    assert!(work.ignored.is_empty(), "{:?}", work.ignored);
    assert!(std::fs::symlink_metadata(work.tree.join("node_modules")).is_err());
    let merged = crate::work::merge_work(&chat.id, &work.key, By::Person).unwrap();
    assert_eq!(merged.state, WorkState::Merged);
    assert_eq!(
        std::fs::read_to_string(chat.project.join("src.js")).unwrap(),
        "module.exports = 'new';\n"
    );
    assert_eq!(
        std::fs::read_to_string(chat.project.join("node_modules/dep/index.js")).unwrap(),
        "module.exports = {greeting: 'DEP-GREETING'};\n"
    );
}

#[test]
fn dependencies_a_helper_reinstalled_stay_out_of_the_merge() {
    let mut chat = Chat::new("reinstall", vec![in_tree("Change src.js")]);
    node_project(&chat);
    let again = if cfg!(windows) {
        "cmd /c rmdir node_modules; New-Item -ItemType Directory node_modules | Out-Null"
    } else {
        "rm node_modules && mkdir node_modules"
    };
    chat.helper(
        "s1",
        vec![
            sh(again),
            write("node_modules/extra.js", "1\n"),
            write(".gitignore", "dist/\n"),
        ],
    );
    let out = chat.turn();
    let work = chat.work("s1");
    assert_eq!(work.files, [".gitignore"], "{out:?} {:?}", chat.seen("s1"));
    assert!(chat.project.join("node_modules/dep/index.js").is_file());
    assert!(!chat.project.join("node_modules/extra.js").exists());
}

#[cfg(unix)]
#[test]
fn a_workspace_package_in_node_modules_is_the_worktrees_own() {
    let mut chat = Chat::new("mono", vec![in_tree("Change the package")]);
    node_project(&chat);
    put(
        &chat.project,
        "packages/lib/index.js",
        "module.exports = 'LIB-OLD';\n",
    );
    std::fs::create_dir(chat.project.join("node_modules/@app")).unwrap();
    std::os::unix::fs::symlink(
        "../../packages/lib",
        chat.project.join("node_modules/@app/lib"),
    )
    .unwrap();
    chat.helper(
        "s1",
        vec![
            write("packages/lib/index.js", "module.exports = 'LIB-NEW';\n"),
            read("node_modules/@app/lib/index.js"),
            read("node_modules/dep/index.js"),
        ],
    );
    chat.turn();
    let seen = chat.seen("s1");
    assert!(seen[1].contains("LIB-NEW"), "{seen:?}");
    assert!(seen[2].contains("DEP-GREETING"), "{seen:?}");
    assert_eq!(chat.work("s1").files, ["packages/lib/index.js"]);
    assert!(chat
        .project
        .join("node_modules/@app/lib/index.js")
        .is_file());
}

#[test]
fn helpers_of_one_project_share_a_build_cache() {
    let mut chat = Chat::new(
        "cache",
        vec![in_tree("Build it"), in_tree("Build it again")],
    );
    put(&chat.project, ".gitignore", "/target\n");
    put(
        &chat.project,
        "Cargo.toml",
        "[package]\nname = \"my-app\"\n",
    );
    put(&chat.project, "target/own.txt", "the project's own build\n");
    let keep = if cfg!(windows) {
        "[IO.File]::WriteAllText((Join-Path (Get-Location) 'target/kept.txt'), 'CACHED-BUILD')"
    } else {
        "echo CACHED-BUILD > target/kept.txt"
    };
    chat.helper("s1", vec![sh(keep)]);
    chat.helper("s2", vec![read("target/kept.txt")]);
    let out = chat.turn();
    let seen = chat.seen("s2");
    assert!(seen[0].contains("CACHED-BUILD"), "{seen:?} {out:?}");
    assert_eq!(chat.work("s1").state, WorkState::Empty);
    assert_eq!(chat.work("s2").state, WorkState::Empty);
    assert!(!chat.project.join("target/kept.txt").exists());
}

#[test]
fn a_worktree_outside_a_project_chat_gets_no_links() {
    let mut chat = Chat::new("outside", vec![in_tree("Look at the deps")]);
    crate::code_guard::set(&chat.id, None);
    crate::code_guard::set_project_chat(&chat.id, false);
    node_project(&chat);
    chat.helper("s1", vec![read("node_modules/dep/index.js")]);
    chat.turn();
    let seen = chat.seen("s1");
    assert!(!seen[0].contains("DEP-GREETING"), "{seen:?}");
}

#[test]
fn whoever_waits_for_a_helper_honors_the_time_it_earned() {
    use crate::subagent_policy::{budget, Clock};
    use std::time::{Duration, Instant};
    let waited = |progress: bool| {
        let mut share = budget(0, false, None, false);
        share.wall = Duration::from_millis(1200);
        let start = Instant::now();
        let mut clock = Clock::new(share, start);
        for i in 0..3 {
            let status = if progress { "completed" } else { "failed" };
            for status in ["in_progress", status] {
                let ev = crate::LoopEvent::Tool {
                    id: i.to_string(),
                    name: "read_file".into(),
                    status: status.into(),
                    detail: format!("f{i}"),
                    image: None,
                };
                clock.note(&ev);
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(super::ChildNote::Clock(Arc::new(Mutex::new(clock))))
            .unwrap();
        let child = CancelToken::new();
        let (done, timed_out) = super::pump_with_grace(
            &rx,
            &mut |_| {},
            &CancelToken::new(),
            &NoHalt,
            &child,
            start,
            Duration::from_millis(10),
        );
        assert!(done.is_none() && timed_out && child.is_cancelled());
        start.elapsed()
    };
    assert!(waited(false) >= Duration::from_millis(1200));
    assert!(waited(true) >= Duration::from_millis(1800));
}
