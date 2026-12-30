//! OpenRouter's "No endpoints found" 404: another model takes the turn, the
//! failing one cools down, and the chat never reads OpenRouter's raw text.

use serde_json::Value;

use super::*;

const NO_ENDPOINTS_404: &str = r#"{"error":{"message":"No endpoints found that can handle the requested parameters. To learn more about provider routing, visit: https://openrouter.ai/docs/guides/routing/provider-selection","code":404,"metadata":{"routing_funnel":[{"step":"Initial Endpoints","endpoint_count":1}],"failed_routing_step":"Filter by Parameters"}},"user_id":"user_test"}"#;

fn wire(status: u16, body: &str) -> Arc<FreeFailWire> {
    Arc::new(FreeFailWire {
        status,
        body: body.into(),
        sent: Mutex::new(Vec::new()),
    })
}

fn models_sent(wire: &FreeFailWire) -> Vec<String> {
    wire.sent
        .lock()
        .unwrap()
        .iter()
        .map(|b| {
            let v: Value = serde_json::from_str(b).unwrap();
            format!("openrouter/{}", v["model"].as_str().unwrap())
        })
        .collect()
}

fn free_dir(label: &str, wire: &Arc<FreeFailWire>, with_xai: bool) -> PathBuf {
    let dir = test_dir(label);
    providers::use_vault_for(&dir, Arc::new(MemoryVault::default()));
    providers::use_transport_for(&dir, wire.clone());
    save_registry(&dir, &free_fleet(with_xai)).unwrap();
    grant_openrouter(&dir);
    dir
}

fn call(dir: &Path, model: &str, effort: Option<&str>, req: &ResponsesRequest) -> ClientError {
    providers::call_model(
        dir,
        "chat:default",
        model,
        effort,
        req,
        CALL_DATA,
        "conv-1:30",
        &CancelToken::new(),
    )
    .unwrap_err()
}

fn stream_err(dir: &Path, model: &str) -> ClientError {
    providers::stream_model(
        dir,
        "chat:default",
        model,
        None,
        &hello(),
        CALL_DATA,
        "conv-1:31",
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err()
}

#[test]
fn openrouter_no_endpoints_404_is_failover_eligible_and_reads_plainly() {
    let w = wire(404, NO_ENDPOINTS_404);
    let dir = free_dir("no-endpoints-class", &w, false);
    let searched = ResponsesRequest {
        hosted_search: true,
        ..hello()
    };
    let in_stream = format!("data: {NO_ENDPOINTS_404}\n\n");
    let s = wire(200, &in_stream);
    for err in [
        call(&dir, FREE_A, None, &hello()),
        call(&dir, FREE_A, None, &searched),
        stream_err(&dir, FREE_A),
    ] {
        assert_eq!(err.to_string(), providers::NO_ENDPOINT);
        assert!(live::provider_fallible(&err));
        assert!(!live::policy_refused(&err));
    }
    assert_eq!(w.posts(), 3, "one request per call, with or without search");
    providers::use_transport_for(&dir, s);
    assert_eq!(stream_err(&dir, FREE_A).to_string(), providers::NO_ENDPOINT);
    assert!(!providers::NO_ENDPOINT.contains("http"));

    for said in [
        "No endpoints found for vendor/model.",
        "No endpoints found that support tool use.",
        "See https://openrouter.ai/docs/guides/routing/provider-selection",
    ] {
        let body = json!({"error": {"message": said, "code": 404}}).to_string();
        providers::use_transport_for(&dir, wire(404, &body));
        assert_eq!(
            call(&dir, FREE_A, None, &hello()).to_string(),
            providers::NO_ENDPOINT,
            "{said}"
        );
    }

    // A privacy refusal that also says "No endpoints found" keeps its own meaning.
    let policy = r#"{"error":{"message":"No endpoints found matching your data policy (Free model publication).","code":404}}"#;
    providers::use_transport_for(&dir, wire(404, policy));
    assert_eq!(
        call(&dir, FREE_A, None, &hello()).to_string(),
        providers::POLICY_REFUSED
    );
    providers::use_transport_for(&dir, wire(404, r#"{"error":{"message":"Not here"}}"#));
    assert_eq!(
        call(&dir, FREE_A, None, &hello()).to_string(),
        "HTTP 404: Not here"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn openrouter_no_endpoints_cools_that_model_and_hands_the_turn_on() {
    let w = Arc::new(SequenceWire::new(vec![
        Ok(HttpReply {
            status: 404,
            body: NO_ENDPOINTS_404.into(),
            headers: Vec::new(),
        }),
        Ok(HttpReply {
            status: 200,
            body: OR_REPLY.into(),
            headers: Vec::new(),
        }),
    ]));
    let dir = test_dir("no-endpoints-handoff");
    providers::use_vault_for(&dir, Arc::new(MemoryVault::default()));
    providers::use_transport_for(&dir, w.clone());
    save_registry(&dir, &free_fleet(false)).unwrap();
    grant_openrouter(&dir);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let mut shown = String::new();
    let out = live::stream_routed(
        &XaiDown,
        &chat("no-endpoints-1", &["solve for x: 3x + 7 = 22"]),
        &CancelToken::new(),
        &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                shown.push_str(&t);
            }
        },
        "chat:default",
    )
    .expect("the next model takes the turn");
    assert_eq!(out.text, "hello from the provider");
    assert_eq!(shown, "hello from the provider");
    let models: Vec<String> = w
        .sent()
        .iter()
        .filter(|(url, _, _)| url.ends_with("/chat/completions"))
        .map(|(_, _, b)| {
            let v: Value = serde_json::from_str(b).unwrap();
            format!("openrouter/{}", v["model"].as_str().unwrap())
        })
        .collect();
    assert_eq!(models.len(), 2, "{models:?}");
    assert_ne!(models[0], models[1]);
    let now = nyx_core::now_ms();
    assert!(live::cooling(&dir, &models[0], now + 2 * 60_000));
    assert!(!live::cooling(&dir, &models[1], now));
    assert!(!live::cooling(&dir, &models[0], now + 6 * 60_000));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn non_stream_no_endpoints_hands_off_and_cools() {
    let w = wire(404, NO_ENDPOINTS_404);
    let dir = free_dir("no-endpoints-call", &w, true);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = super::ROUTING_SET.lock().unwrap_or_else(|e| e.into_inner());
    let _retain = super::RetainOn::on();
    let grok = GrokOk(Mutex::new(String::new()));
    let call = super::super::ModelCall::xai(
        FREE_A,
        None,
        "chat:default",
        "no-endpoints-call-1",
        vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("solve for x: 3x + 7 = 22".into())],
        }],
    );
    let routed = super::super::call_model(&grok, &call, &CancelToken::new()).unwrap();
    assert_eq!(routed.out.text, "hello from grok");
    let sent = models_sent(&w);
    assert!((1..=2).contains(&sent.len()), "{sent:?}");
    assert!(sent
        .iter()
        .all(|m| live::cooling(&dir, m, nyx_core::now_ms())));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn exhausted_no_endpoints_failover_ends_on_the_plain_message() {
    let w = wire(404, NO_ENDPOINTS_404);
    let dir = free_dir("no-endpoints-exhausted", &w, false);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let err = live::stream_routed(
        &XaiDown,
        &chat("no-endpoints-x", &["solve for x: 3x + 7 = 22"]),
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    )
    .unwrap_err();
    assert_eq!(err.to_string(), providers::NO_ENDPOINT);
    let sent = models_sent(&w);
    assert!((2..=4).contains(&sent.len()), "{sent:?}");
    let _ = std::fs::remove_dir_all(dir);
}

struct ShowThinking;

impl ShowThinking {
    fn on() -> Self {
        super::super::policy::set_show_thinking(true);
        Self
    }
}

impl Drop for ShowThinking {
    fn drop(&mut self) {
        super::super::policy::set_show_thinking(false);
    }
}

fn listed(id: &str, tools: bool, reasoning: bool) -> ModelMeta {
    ModelMeta {
        efforts: None,
        tool_calling: Some(tools),
        reasoning: Some(reasoning),
        ..free_meta(id)
    }
}

fn listing(rows: Vec<ModelMeta>) -> Registry {
    let mut rows = rows;
    providers::openrouter_efforts(&mut rows);
    let mut reg = Registry::default();
    reg.apply_refresh(&[Listing::new(SourceKind::OpenAiCompatible, rows)], &[], 1);
    reg
}

fn tool_req() -> ResponsesRequest {
    ResponsesRequest {
        tools: vec![
            json!({"type": "function", "name": "read_file", "description": "Read a file", "parameters": {"type": "object", "properties": {}}}),
        ],
        ..hello()
    }
}

fn body_for(dir: &Path, wire: &Wire, model: &str, class: &str, effort: Option<&str>) -> Value {
    providers::call_model(
        dir,
        class,
        model,
        effort,
        &tool_req(),
        CALL_DATA,
        "conv-1:32",
        &CancelToken::new(),
    )
    .unwrap();
    serde_json::from_str(wire.bodies().last().unwrap()).unwrap()
}

#[test]
fn an_openrouter_request_carries_only_fields_its_model_takes() {
    let (dir, wire) = setup("no-endpoints-params");
    grant_openrouter(&dir);
    save_registry(
        &dir,
        &listing(vec![
            listed(FREE_A, true, false),
            listed(FREE_B, false, true),
        ]),
    )
    .unwrap();
    let plain = body_for(&dir, &wire, FREE_A, "unlisted:class", Some("high"));
    let keys: Vec<&str> = plain
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "messages",
            "model",
            "provider",
            "session_id",
            "stream",
            "stream_options",
            "tools"
        ]
    );

    let fit = super::super::policy::Fit {
        needs_tools: true,
        ..Default::default()
    };
    let reg = listing(vec![
        listed(FREE_A, true, false),
        listed(FREE_B, false, true),
    ]);
    let fits = |id| super::super::policy::fits_any_cost(&reg, &BTreeMap::new(), id, fit, NOW);
    assert_eq!((fits(FREE_A), fits(FREE_B)), (true, false));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_backup_takes_the_thinking_a_shown_turn_asks_for() {
    let shown = ShowThinking::on();
    let (dir, wire) = setup("no-endpoints-backup");
    grant_openrouter(&dir);
    save_registry(
        &dir,
        &listing(vec![
            listed(FREE_A, true, true),
            listed(FREE_B, true, false),
        ]),
    )
    .unwrap();
    let body = body_for(&dir, &wire, FREE_A, "chat:quick", None);
    assert_eq!(body["reasoning"], json!({"enabled": true}));
    assert_eq!(body.get("models"), None, "{body}");
    drop(shown);
    let body = body_for(&dir, &wire, FREE_A, "chat:quick", None);
    assert_eq!(
        body["models"],
        json!(["z-ai/glm-5.3:free", "recursive/flint-v1.1:free"])
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unsupported_response_format_is_left_out() {
    let mut body = json!({"model": "vendor/x:free", "response_format": {"type": "json_object"}, "reasoning": {"effort": "low"}});
    providers::fit_openrouter_body(
        &mut body,
        &ModelMeta {
            structured_output: Some(false),
            reasoning: Some(true),
            ..ModelMeta::default()
        },
    );
    assert_eq!(
        body,
        json!({"model": "vendor/x:free", "reasoning": {"effort": "low"}})
    );
}
