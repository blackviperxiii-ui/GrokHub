//! Concept search through `code_explore` in a project chat.

use crate::events::Engine;
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::{
    AuthKind, CancelToken, EngineParts, HaltCheck, InputItem, ModelClient, NativeEngine, SteerQueue,
};
use std::sync::{Arc, Mutex};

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
                        arguments: serde_json::json!({ "query": query, "mode": "search" })
                            .to_string(),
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
fn a_project_chat_finds_code_by_what_its_doc_comment_says() {
    let root = std::env::temp_dir().join(format!("grokhub-search-chat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (cfg, ws) = (root.join("cfg"), root.join("my-app"));
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    std::fs::write(ws.join("a.rs"), "pub fn boot() {}\n").unwrap();
    std::fs::write(
        ws.join("b.rs"),
        "/// Validates the session credential.\npub fn check_token() {}\n",
    )
    .unwrap();
    crate::tools::registry::set_enabled_for_tests(Some(true));
    let id = format!("search-chat-{}", std::process::id());
    crate::code_guard::set(&id, Some(Arc::new(|_, _, _| None)));
    crate::code_guard::set_project_chat(&id, true);

    let client = Arc::new(Script {
        queries: Mutex::new(vec!["validating session credentials"]),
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
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    assert!(
        outputs[0].contains(
            "Matches:\nb.rs:2-2  function  check_token  pub fn check_token()\n    Validates the session credential.\n"
        ),
        "{outputs:?}"
    );
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}
