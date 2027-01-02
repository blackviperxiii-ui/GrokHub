//! Repo map queries and the `lsp` offer in a project chat.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::events::Engine;
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::{
    AuthKind, CancelToken, EngineParts, HaltCheck, InputItem, ModelClient, NativeEngine, SteerQueue,
};

/// Makes each call once, in order, and keeps what came back.
#[derive(Default)]
struct Script {
    calls: Mutex<Vec<(&'static str, Value)>>,
    outputs: Mutex<Vec<String>>,
    tools: Mutex<Vec<String>>,
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &crate::ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(crate::StreamEvent),
    ) -> Result<crate::TurnOutput, crate::ClientError> {
        if !req.tools.is_empty() {
            let mut tools = self.tools.lock().unwrap();
            if tools.is_empty() {
                *tools = req
                    .tools
                    .iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_string))
                    .collect();
            }
            *self.outputs.lock().unwrap() = req
                .input
                .iter()
                .filter_map(|item| match item {
                    InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                    _ => None,
                })
                .collect();
            let mut calls = self.calls.lock().unwrap();
            if !calls.is_empty() {
                let (name, args) = calls.remove(0);
                return Ok(crate::TurnOutput {
                    calls: vec![crate::FunctionCall {
                        call_id: format!("call-{}", calls.len()),
                        name: name.into(),
                        arguments: args.to_string(),
                    }],
                    ..Default::default()
                });
            }
        }
        sink(crate::StreamEvent::TextDelta("Done.".into()));
        Ok(crate::TurnOutput {
            text: "Done.".into(),
            ..Default::default()
        })
    }
}

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

struct Chat {
    root: PathBuf,
    ws: PathBuf,
    id: String,
    _guard: crate::perm::ConfigGuard,
}

impl Chat {
    fn new(tag: &str) -> Self {
        let id = format!("map-rank-{tag}-{}", std::process::id());
        let root = std::env::temp_dir().join(&id);
        let _ = std::fs::remove_dir_all(&root);
        let (cfg, ws) = (root.join("cfg"), root.join("my-app"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let guard = crate::perm::ConfigGuard::set(&cfg);
        crate::tools::registry::set_enabled_for_tests(Some(true));
        crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
        crate::code_guard::set_project_chat(&id, true);
        Self {
            root,
            ws,
            id,
            _guard: guard,
        }
    }

    fn write(&self, rel: &str, body: impl AsRef<[u8]>) {
        let path = self.ws.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// Runs one turn and returns the tools offered and each call's output.
    fn turn(&self, calls: Vec<(&'static str, Value)>) -> (Vec<String>, Vec<String>) {
        let client = Arc::new(Script {
            calls: Mutex::new(calls),
            ..Default::default()
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: client.clone(),
            workspace: self.ws.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: self.id.clone(),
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
            permits: Arc::new(ClosedPermits),
        });
        engine
            .prompt(
                "Inspect the source files in this project and explain the alpha function",
                None,
                &mut |_| {},
            )
            .unwrap();
        let tools = client.tools.lock().unwrap().clone();
        let outputs = client.outputs.lock().unwrap().clone();
        (tools, outputs)
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        crate::code_guard::set(&self.id, None);
        crate::code_guard::set_project_chat(&self.id, false);
        crate::tools::registry::set_enabled_for_tests(None);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn age(chat: &Chat, rel: &str) {
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(chat.ws.join(rel))
        .unwrap()
        .set_modified(old)
        .unwrap();
}

fn first_file(map: &str) -> &str {
    map.lines()
        .skip_while(|l| !l.starts_with("<repo_map "))
        .nth(1)
        .unwrap_or("")
}

#[test]
fn a_query_finds_a_file_outside_the_usual_sample() {
    let chat = Chat::new("thousand");
    for i in 0..1000 {
        chat.write(
            &format!("src/m{i}.rs"),
            format!("pub fn id() -> u32 {{ {i} }}\npub fn item_{i}() -> u32 {{ id() }}\n"),
        );
    }
    chat.write(
        "zz/ledger.rs",
        "pub fn zebra_billing_ledger() -> u32 { 7 }\n",
    );
    chat.write(
        "zz/other.rs",
        "// Reconciles every shipment manifest.\npub fn run_all() {}\n",
    );
    chat.write("zz/edit_verify.rs", "pub fn plan() {}\n");
    for rel in ["zz/ledger.rs", "zz/other.rs", "zz/edit_verify.rs"] {
        age(&chat, rel);
    }
    let plain = crate::repo_map::build(&chat.ws, &Default::default());
    assert!(!plain.symbols.iter().any(|s| s.file.starts_with("zz/")));

    let ask = |q: &str| ("repo_map", serde_json::json!({ "query": q }));
    let (_, out) = chat.turn(vec![
        ask("zebra_billing_ledger"),
        ask("shipment manifest"),
        ask("edit verify"),
    ]);
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(out[0].contains("400 of 1003 files"), "{}", out[0]);
    assert_eq!(first_file(&out[0]), "zz/ledger.rs:");
    assert_eq!(first_file(&out[1]), "zz/other.rs:");
    assert_eq!(first_file(&out[2]), "zz/edit_verify.rs:");
}

#[test]
fn a_second_map_reuses_parsed_files_and_sees_edits() {
    let chat = Chat::new("again");
    for i in 0..150 {
        let body: String = (0..30)
            .map(|j| {
                format!(
                    "pub fn part_{i}_{j}(a: u32) -> u32 {{\n    let b = a + {j};\n    b * 2\n}}\n"
                )
            })
            .collect();
        chat.write(&format!("m{i}.rs"), body);
    }
    let config = crate::repo_map::RepoMapConfig::default();
    let timed = || {
        let start = std::time::Instant::now();
        let map = crate::repo_map::build(&chat.ws, &config);
        (start.elapsed(), map)
    };
    let (first, before) = timed();
    let mut second = std::time::Duration::MAX;
    for _ in 0..3 {
        let (took, after) = timed();
        assert_eq!(after, before);
        second = second.min(took);
    }
    eprintln!("first {first:?}, second {second:?}");
    assert!(second * 3 <= first, "first {first:?}, second {second:?}");

    chat.write("m0.rs", "pub fn replaced() {}\n");
    let map = crate::repo_map::build(&chat.ws, &config);
    let names: Vec<&str> = map
        .symbols
        .iter()
        .filter(|s| s.file == "m0.rs")
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["replaced"]);
}

#[test]
fn lsp_is_offered_only_with_a_server_for_the_projects_language() {
    use crate::tools::lsp::{ServerKind, TestResolverGuard};
    let only = |kind: ServerKind| {
        TestResolverGuard::set(move |k| (k == kind).then(|| (PathBuf::from("server"), Vec::new())))
    };
    let offered = |tag: &str| {
        let chat = Chat::new(tag);
        chat.write("pkg/main.go", "package main\n");
        let (tools, _) = chat.turn(Vec::new());
        assert!(tools.iter().any(|t| t == "repo_map"), "{tools:?}");
        let lean = {
            crate::tools::registry::begin_turn(&chat.id);
            let gate = Gate {
                mode: PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            };
            crate::tools::schemas_for_job(&gate, &crate::tools::ToolSet::coding())
                .iter()
                .any(|t| t["name"] == "lsp")
        };
        let gate = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        crate::tools::schemas_for(&gate);
        let local = !crate::tools::registry::load_for_ask(&chat.id, &["lsp"]).is_empty();
        let asked =
            crate::tools::registry::run_load_tool_schema(&serde_json::json!({"name": "lsp"}));
        assert!(!asked.failed, "{}", asked.text);
        (tools.iter().any(|t| t == "lsp"), lean, local)
    };
    {
        let _none = TestResolverGuard::none();
        assert_eq!(offered("none"), (false, false, false));
    }
    {
        let _other = only(ServerKind::Rust);
        assert_eq!(offered("other"), (false, false, false));
    }
    let _go = only(ServerKind::Go);
    assert_eq!(offered("go"), (true, true, true));
}

#[test]
fn a_path_may_start_with_the_project_folders_own_name() {
    let chat = Chat::new("own-name");
    chat.write("top.rs", "pub fn top_level() {}\n");
    chat.write("src/lib.rs", "pub fn inner_part() {}\n");
    let ask = |p: &str| ("repo_map", serde_json::json!({ "path": p }));
    let (_, out) = chat.turn(vec![ask("my-app"), ask("./my-app/src"), ask("other-app")]);
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(
        out[0].contains("top_level") && out[0].contains("inner_part"),
        "{}",
        out[0]
    );
    assert!(
        out[1].contains("inner_part") && !out[1].contains("top_level"),
        "{}",
        out[1]
    );
    assert!(out[2].contains("path is not a directory"), "{}", out[2]);

    chat.write("my-app/real.rs", "pub fn real_subfolder() {}\n");
    let (_, out) = chat.turn(vec![ask("my-app")]);
    assert!(
        out[0].contains("real_subfolder") && !out[0].contains("top_level"),
        "{}",
        out[0]
    );
}
