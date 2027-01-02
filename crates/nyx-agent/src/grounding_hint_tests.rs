//! Failed-read hints and clipped rules in a project chat.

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
    seen: Mutex<String>,
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &crate::ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(crate::StreamEvent),
    ) -> Result<crate::TurnOutput, crate::ClientError> {
        if !req.tools.is_empty() {
            *self.seen.lock().unwrap() = format!("{:?}", req.input);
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
    system: String,
    ask: String,
    seen: std::cell::RefCell<String>,
    _guard: crate::perm::ConfigGuard,
}

impl Chat {
    fn new(tag: &str) -> Self {
        let id = format!("read-hints-{tag}-{}", std::process::id());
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
            system: "sys".into(),
            ask: "Inspect the source files in this project and explain the alpha function".into(),
            seen: Default::default(),
            _guard: guard,
        }
    }

    fn write(&self, rel: &str, body: impl AsRef<[u8]>) {
        let path = self.ws.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// Runs one turn and returns each call's output.
    fn turn(&self, calls: Vec<(&'static str, Value)>) -> Vec<String> {
        let client = Arc::new(Script {
            calls: Mutex::new(calls),
            ..Default::default()
        });
        let mut engine = NativeEngine::new(EngineParts {
            client: client.clone(),
            workspace: self.ws.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: self.system.clone(),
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
        engine.prompt(&self.ask, None, &mut |_| {}).unwrap();
        *self.seen.borrow_mut() = client.seen.lock().unwrap().clone();
        client.outputs.lock().unwrap().clone()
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

use serde_json::json;

const HINT: &str = "That path failed to read";

#[test]
fn only_a_wrong_path_gets_the_path_hint() {
    let chat = Chat::new("hint");
    chat.write("a.go", "package main\n");
    let out = chat.turn(vec![
        ("grep", json!({"pattern": "check_token(?=\\()"})),
        ("grep", json!({"glob": "*.go"})),
        ("read_file", json!({"target_file": "missing.go"})),
        ("list_dir", json!({"path": "nowhere"})),
        ("list_dir", json!({"path": "a.go"})),
    ]);
    assert_eq!(out.len(), 5, "{out:?}");
    assert!(out[0].contains("regex"), "{}", out[0]);
    assert!(out[1].contains("pattern is required"), "{}", out[1]);
    assert!(!out[0].contains(HINT), "{}", out[0]);
    assert!(!out[1].contains(HINT), "{}", out[1]);
    for wrong in &out[2..] {
        assert!(wrong.contains(HINT), "{wrong}");
    }
}

#[test]
fn plain_chat_keeps_the_hint_on_every_failed_read() {
    let chat = Chat::new("plain");
    crate::code_guard::set(&chat.id, None);
    crate::code_guard::set_project_chat(&chat.id, false);
    let out = chat.turn(vec![("grep", json!({"pattern": "("}))]);
    assert!(out[0].contains(HINT), "{}", out[0]);
}

#[test]
fn legacy_text_is_named_and_binary_stays_binary() {
    let chat = Chat::new("legacy");
    chat.write("c.txt", b"caf\xe9 au lait\nsecond line\n");
    let mut wide = vec![0xFF, 0xFE];
    wide.extend("hello\n".encode_utf16().flat_map(u16::to_le_bytes));
    chat.write("w.txt", wide);
    chat.write("b.bin", [0x7F, b'E', b'L', b'F', 2, 1, 1, 0, 0xFF]);
    let read = |p: &str| ("read_file", json!({"target_file": p}));
    let out = chat.turn(vec![read("c.txt"), read("w.txt"), read("b.bin")]);
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(
        out[0].contains("not UTF-8 (it looks like Windows-1252 or Latin-1)"),
        "{}",
        out[0]
    );
    assert!(
        out[1].contains("not UTF-8 (it looks like UTF-16)"),
        "{}",
        out[1]
    );
    assert!(out[2].contains("file is binary"), "{}", out[2]);
    assert!(out.iter().all(|o| !o.contains(HINT)), "{out:?}");
}

fn long_rules() -> String {
    let mut rules = "- keep things tidy and tested\n".repeat(70 * 1024 / 30);
    rules.push_str("LAST RULE\n");
    rules
}

#[test]
fn long_rules_end_with_a_notice_naming_the_file() {
    let mut chat = Chat::new("rules");
    chat.write("AGENTS.md", long_rules());
    chat.write("CLAUDE.md", "later rules\n");
    chat.system = crate::system_prompt_parts("sys", "", &chat.ws);
    let start = chat.system.find("<agents>\n").unwrap() + "<agents>\n".len();
    let end = chat.system.find("\n</agents>").unwrap();
    let rules = chat.system[start..end].to_string();
    assert!(rules.len() <= 64 * 1024, "{}", rules.len());
    assert!(!rules.contains("LAST RULE"));
    let last = rules.lines().last().unwrap();
    let named = format!(
        "[Rules truncated at 64 KiB. Read the rest with read_file: {}, {}]",
        chat.ws.join("AGENTS.md").display(),
        chat.ws.join("CLAUDE.md").display()
    );
    assert!(last.starts_with("[Rules truncated at 64 KiB."), "{last}");
    assert!(last.ends_with(&named[named.len() - 20..]), "{last}");
    assert!(last.contains("AGENTS.md, "), "{last}");
    chat.turn(Vec::new());
    assert!(chat.seen.borrow().contains("Rules truncated at 64 KiB"));
}

#[test]
fn short_rules_get_no_notice_and_long_folder_rules_do() {
    let chat = Chat::new("folder");
    chat.write("AGENTS.md", "be kind\n");
    chat.write("sub/AGENTS.md", long_rules());
    chat.write("sub/a.rs", "fn a() {}\n");
    let system = crate::system_prompt_parts("sys", "", &chat.ws);
    assert!(system.contains("be kind\n</agents>"), "{system}");
    let out = chat.turn(vec![("read_file", json!({"target_file": "sub/a.rs"}))]);
    assert!(
        out[0].contains("[Rules truncated at 64 KiB. Read the rest with read_file: sub/AGENTS.md]"),
        "{}",
        &out[0][out[0].len().saturating_sub(300)..]
    );
}
