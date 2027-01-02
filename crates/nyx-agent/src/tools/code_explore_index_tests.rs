//! `code_explore` in a project chat while the code index is still building.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::code_graph;
use crate::events::Engine;
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::{
    AuthKind, CancelToken, EngineParts, HaltCheck, InputItem, ModelClient, NativeEngine, SteerQueue,
};

/// Looks up each query once, in order, and keeps what came back.
#[derive(Default)]
struct Script {
    queries: Mutex<Vec<&'static str>>,
    outputs: Mutex<Vec<String>>,
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &crate::ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(crate::StreamEvent),
    ) -> Result<crate::TurnOutput, crate::ClientError> {
        if !req.tools.is_empty() {
            *self.outputs.lock().unwrap() = req
                .input
                .iter()
                .filter_map(|item| match item {
                    InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                    _ => None,
                })
                .collect();
            let mut queries = self.queries.lock().unwrap();
            if !queries.is_empty() {
                let query = queries.remove(0);
                return Ok(crate::TurnOutput {
                    calls: vec![crate::FunctionCall {
                        call_id: format!("call-{}", queries.len()),
                        name: "code_explore".into(),
                        arguments: serde_json::json!({ "query": query }).to_string(),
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

#[test]
fn a_project_chat_gets_an_answer_before_the_index_is_built() {
    let root = std::env::temp_dir().join(format!("grokhub-index-chat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (cfg, ws) = (root.join("cfg"), root.join("my-app"));
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    for i in 0..80 {
        std::fs::write(
            ws.join(format!("m{i:02}.rs")),
            format!("pub fn part{i}() -> u32 {{\n    part{}() + 1\n}}\n", i + 1),
        )
        .unwrap();
    }
    std::fs::write(ws.join("zz.rs"), "pub fn alpha() -> u32 {\n    7\n}\n").unwrap();
    crate::tools::registry::set_enabled_for_tests(Some(true));
    let id = format!("index-chat-{}", std::process::id());
    crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
    crate::code_guard::set_project_chat(&id, true);

    code_graph::hold_index(&ws, &cfg, 1);
    code_graph::warm_up(&ws, &cfg);
    code_graph::wait_index_held(&ws, &cfg);

    let client = Arc::new(Script {
        queries: Mutex::new(vec!["alpha", "part3"]),
        ..Default::default()
    });
    let mut engine = NativeEngine::new(EngineParts {
        client: client.clone(),
        workspace: ws.clone(),
        model: "grok-4.7".into(),
        effort: None,
        system: "sys".into(),
        conversation_id: id.clone(),
        auth_kind: AuthKind::ApiKey,
        max_turns: 6,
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
    crate::code_guard::set(&id, None);
    crate::code_guard::set_project_chat(&id, false);
    crate::tools::registry::set_enabled_for_tests(None);

    let outputs = client.outputs.lock().unwrap().clone();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    for out in &outputs {
        assert!(out.contains("Index: 24 of 81 files covered (29%)"), "{out}");
    }
    assert!(
        outputs[0].contains("zz.rs:1-3  function  alpha"),
        "{outputs:?}"
    );
    assert!(
        outputs[1].contains("m02.rs:2  part2  part3() + 1"),
        "{outputs:?}"
    );

    // Indexing outlives the turn.
    assert!(code_graph::is_indexing(&ws, &cfg));
    code_graph::release_index(&ws, &cfg);
    let until = Instant::now() + Duration::from_secs(120);
    while code_graph::is_indexing(&ws, &cfg) {
        assert!(Instant::now() < until, "indexing never finished");
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = super::run(&ws, &serde_json::json!({ "query": "part70" }));
    assert!(
        out.text
            .starts_with("Sync: indexed 81, changed 0, removed 0\n"),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("m69.rs:2  part69  part70() + 1"),
        "{}",
        out.text
    );
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}
