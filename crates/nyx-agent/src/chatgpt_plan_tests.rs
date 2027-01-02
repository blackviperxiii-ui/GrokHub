use super::*;
use crate::client::{ContentPart, InputItem};
use crate::harness::{grant_destination, use_key_store_for, MemoryKeyStore, UserClick};
use nyx_core::wire::Thought;
use std::sync::Arc;
use std::time::Duration;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nyx-chatgpt-plan-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    use_key_store_for(&dir, Arc::new(MemoryKeyStore::new()));
    dir
}

fn install_fakes(delay_ms: u64) -> FakeHttp {
    let vault = Arc::new(MemoryVault::default());
    *TEST_VAULT.lock().unwrap() = Some(vault);
    let fake = FakeHttp {
        posts: Arc::new(Mutex::new(Vec::new())),
        refresh_delay_ms: delay_ms,
    };
    *TEST_HTTP.lock().unwrap() = Some(fake.clone());
    fake
}

fn save_expired() {
    save_session(&Session {
        client_id: "issued-client".into(),
        access_token: "access-fake-1".into(),
        refresh_token: "refresh-fake-1".into(),
        id_token: "id-fake".into(),
        expires_at_ms: 1,
        scope: nyx_core::chatgpt_siwc::SCOPES.into(),
        email: Some("user@example.com".into()),
        name: Some("user".into()),
    })
    .unwrap();
}

#[test]
fn pkce_callback_reads_code_and_client_id_on_auth_callback() {
    let (listener, redirect) = crate::loopback::bind_path("/auth/callback").unwrap();
    assert!(redirect.starts_with("http://127.0.0.1:"));
    assert!(redirect.ends_with("/auth/callback"));
    assert!(!redirect.contains("localhost"));
    let host = redirect
        .trim_start_matches("http://")
        .trim_end_matches("/auth/callback")
        .to_string();
    let client = std::thread::spawn(move || {
        let mut sock = std::net::TcpStream::connect(&host).unwrap();
        use std::io::Write;
        sock.write_all(
            b"GET /auth/callback?code=code-fake&state=state-fake&client_id=issued-client HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .unwrap();
        let mut sink = Vec::new();
        let _ = std::io::Read::read_to_end(&mut sock, &mut sink);
    });
    let hit = crate::loopback::wait_hit_until(
        &listener,
        "state-fake",
        "ChatGPT sign-in",
        Duration::from_secs(5),
        &|| false,
        "/auth/callback",
    )
    .unwrap();
    client.join().unwrap();
    assert_eq!(hit.0, "code-fake");
    assert_eq!(hit.1.as_deref(), Some("issued-client"));
}

#[test]
fn wrong_callback_state_is_refused() {
    let raw = "GET /auth/callback?code=code-fake&state=other HTTP/1.1\r\n";
    let err = nyx_core::pkce::loopback_hit(raw, "state-fake", "ChatGPT sign-in", "/auth/callback")
        .unwrap_err();
    assert!(err.contains("state did not match"), "{err}");
}

#[test]
fn refresh_runs_once_when_two_calls_see_an_expired_token() {
    let fake = install_fakes(80);
    save_expired();
    let dir = temp_dir();
    let a_dir = dir.clone();
    let b_dir = dir.clone();
    let a = std::thread::spawn(move || access_token(&a_dir));
    let b = std::thread::spawn(move || access_token(&b_dir));
    assert_eq!(a.join().unwrap().unwrap(), "access-fake-2");
    assert_eq!(b.join().unwrap().unwrap(), "access-fake-2");
    let posts = fake.posts.lock().unwrap().clone();
    let refreshes = posts
        .iter()
        .filter(|(url, body)| url == TOKEN_URL && body.contains("grant_type=refresh_token"))
        .count();
    assert_eq!(refreshes, 1, "{posts:?}");
    let saved = load_session().unwrap().unwrap();
    assert_eq!(saved.refresh_token, "refresh-fake-2");
    assert_eq!(saved.access_token, "access-fake-2");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sign_out_revokes_the_refresh_token_and_clears_the_keyring() {
    let fake = install_fakes(0);
    save_expired();
    let dir = temp_dir();
    sign_out(&dir).unwrap();
    assert!(load_session().unwrap().is_none());
    let posts = fake.posts.lock().unwrap().clone();
    assert!(
        posts.iter().any(|(url, body)| {
            url.contains("/revoke")
                && body.contains("refresh-fake-1")
                && body.contains("token_type_hint=refresh_token")
                && body.contains("client_id=issued-client")
        }),
        "{posts:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn listed_models_need_the_openai_grant_and_keep_display_names() {
    install_fakes(0);
    save_session(&Session {
        client_id: "issued-client".into(),
        access_token: "access-fake-1".into(),
        refresh_token: "refresh-fake-1".into(),
        id_token: "id-fake".into(),
        expires_at_ms: nyx_core::now_ms() + 3_600_000,
        scope: nyx_core::chatgpt_siwc::SCOPES.into(),
        email: None,
        name: None,
    })
    .unwrap();
    let dir = temp_dir();
    assert!(list_models(&dir).unwrap().is_empty());
    grant_destination(&dir, DEST, CALL_DATA, UserClick::from_click()).unwrap();
    let models = list_models(&dir).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].slug, "gpt-plan");
    assert_eq!(models[0].display_name, "GPT Plan");
    let listing = ChatGptSource {
        config_dir: dir.clone(),
    }
    .fetch()
    .unwrap();
    assert_eq!(listing.kind, Some(SourceKind::ChatGptPlan));
    assert_eq!(listing.models[0].id, "chatgpt/gpt-plan");
    assert_eq!(listing.models[0].prices.completion, Some(0));
    assert_eq!(
        listing.models[0].input_modalities.as_deref(),
        Some(&["text".to_string(), "image".to_string()][..])
    );
    assert_eq!(
        listing.models[0].output_modalities.as_deref(),
        Some(&["text".to_string()][..])
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stream_sends_a_sanitized_body_and_reads_the_reply() {
    install_fakes(0);
    save_session(&Session {
        client_id: "issued-client".into(),
        access_token: "access-fake-1".into(),
        refresh_token: "refresh-fake-1".into(),
        id_token: "id-fake".into(),
        expires_at_ms: nyx_core::now_ms() + 3_600_000,
        scope: nyx_core::chatgpt_siwc::SCOPES.into(),
        email: None,
        name: None,
    })
    .unwrap();
    *TEST_STREAM.lock().unwrap() = Some(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello\"}\n\n\
         data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1},\"output\":[]}}\n\n"
            .into(),
    );
    let dir = temp_dir();
    grant_destination(&dir, DEST, CALL_DATA, UserClick::from_click()).unwrap();
    let req = ResponsesRequest {
        model: "chatgpt/gpt-plan".into(),
        effort: None,
        input: vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText("Be brief.".into())],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("Hi".into())],
            },
        ],
        conversation_id: "c1".into(),
        tools: vec![
            serde_json::json!({"type":"function","name":"read_file","parameters":{"type":"object"}}),
        ],
        hosted_search: true,
        call_timeout: None,
        text_format: None,
    };
    let mut seen = String::new();
    let out = stream_model(
        &dir,
        "chatgpt/gpt-plan",
        None,
        &req,
        CALL_DATA,
        &CancelToken::new(),
        &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                seen.push_str(&t);
            }
        },
    )
    .unwrap();
    assert_eq!(out.text, "Hello");
    assert_eq!(seen, "Hello");
    assert_eq!(out.usage.input_tokens, 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_plan_reply_streams_its_thinking_and_keeps_the_sealed_reasoning() {
    let sse = concat!(
        r#"data: {"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"Say hi."}"#,
        "\n\n",
        r#"data: {"type":"response.output_item.done","item":{"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"Say hi."}],"encrypted_content":"enc-1"}}"#,
        "\n\n",
        r#"data: {"type":"response.output_text.delta","delta":"Hi."}"#,
        "\n\n",
        r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1},"output":[]}}"#,
        "\n\n",
    );
    let mut seen = Vec::new();
    let out = fold_sse(
        Box::new(std::io::Cursor::new(sse)),
        "gpt-plan",
        &CancelToken::new(),
        &mut |ev| match ev {
            StreamEvent::ReasoningDelta(Thought { text: t, .. }) => {
                seen.push(format!("thought:{t}"))
            }
            StreamEvent::TextDelta(t) => seen.push(format!("text:{t}")),
            _ => {}
        },
    )
    .unwrap();
    assert_eq!(seen, ["thought:Say hi.", "text:Hi."]);
    assert_eq!(out.reasoning, "Say hi.");
    let (item, wrote) = out.reasoning_items[0].reasoning_of("reasoning").unwrap();
    assert_eq!(out.reasoning_items.len(), 1);
    assert_eq!(item["encrypted_content"], "enc-1");
    assert_eq!(wrote, "chatgpt/gpt-plan");
    // The plan gets it back; an API key's account couldn't open it.
    let req = ResponsesRequest {
        model: "chatgpt/gpt-plan".into(),
        effort: None,
        input: vec![
            out.reasoning_items[0].clone(),
            InputItem::Message {
                role: "assistant".into(),
                content: vec![ContentPart::InputText("Hi.".into())],
            },
        ],
        conversation_id: "c1".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    let sent = |account: &str| {
        crate::route::providers::openai_responses_body("gpt-plan", None, &req, false, account)
            .to_string()
            .contains("enc-1")
    };
    assert!(sent(&account("gpt-plan")));
    assert!(!sent("gpt-plan"));
}

#[test]
fn stream_error_maps_a_plan_usage_code() {
    install_fakes(0);
    save_session(&Session {
        client_id: "issued-client".into(),
        access_token: "access-fake-1".into(),
        refresh_token: "refresh-fake-1".into(),
        id_token: "id-fake".into(),
        expires_at_ms: nyx_core::now_ms() + 3_600_000,
        scope: nyx_core::chatgpt_siwc::SCOPES.into(),
        email: None,
        name: None,
    })
    .unwrap();
    *TEST_STREAM.lock().unwrap() = Some(
        "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n"
            .into(),
    );
    let dir = temp_dir();
    grant_destination(&dir, DEST, CALL_DATA, UserClick::from_click()).unwrap();
    let req = ResponsesRequest {
        model: "chatgpt/gpt-plan".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("Hi".into())],
        }],
        conversation_id: "c1".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    let err = stream_model(
        &dir,
        "chatgpt/gpt-plan",
        None,
        &req,
        CALL_DATA,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ClientError::RateLimited { .. }), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("usage limit"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn plan_errors_map_to_protocol_auth_and_rate_limit() {
    let body = |code: &str| format!(r#"{{"error":{{"code":"{code}","message":"no"}}}}"#);
    assert!(matches!(
        plan_client_error(400, &body("subscription_sharing_unsupported_capability")),
        Some(ClientError::Protocol(_))
    ));
    assert!(matches!(
        plan_client_error(403, &body("subscription_sharing_user_not_eligible")),
        Some(ClientError::Auth { status: 403, .. })
    ));
    assert!(matches!(
        plan_client_error(429, &body("subscription_sharing_usage_limit_exceeded")),
        Some(ClientError::RateLimited { .. })
    ));
    let sse_400 = map_stream_client_error("subscription_sharing_unsupported_capability");
    assert!(matches!(sse_400, ClientError::Protocol(_)), "{sse_400:?}");
    let sse_403 = map_stream_client_error("subscription_sharing_user_not_eligible");
    assert!(
        matches!(sse_403, ClientError::Auth { status: 403, .. }),
        "{sse_403:?}"
    );
}

#[test]
fn plan_calls_never_target_backend_api() {
    let src = include_str!("chatgpt_plan.rs");
    assert!(!src.contains("backend-api"));
    assert!(src.contains("https://api.openai.com/v1/responses"));
}

/// Signing in to another ChatGPT account must not strand the chats the first
/// one reasoned in.
#[test]
fn a_chat_another_plan_account_reasoned_in_still_gets_an_answer() {
    install_fakes(0);
    let dir = temp_dir();
    install_signed_plan_for_tests(&dir);
    *TEST_STREAM.lock().unwrap() = Some(
        concat!(
            r#"data: {"type":"response.output_text.delta","delta":"Hi."}"#,
            "\n\n",
            r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":1},"output":[]}}"#,
            "\n\n",
        )
        .into(),
    );
    let sealed =
        r#"{"id":"rs_1","type":"reasoning","summary":[],"encrypted_content":"enc-other-account"}"#;
    let say = |role: &str, text: &str| InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    };
    let req = ResponsesRequest {
        model: "chatgpt/gpt-plan".into(),
        effort: None,
        input: vec![
            say("user", "Hi"),
            InputItem::reasoning(sealed, "chatgpt/gpt-plan").unwrap(),
            say("assistant", "Hello."),
            say("user", "Again"),
        ],
        conversation_id: "c1".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    let out = stream_model(
        &dir,
        "chatgpt/gpt-plan",
        None,
        &req,
        CALL_DATA,
        &CancelToken::new(),
        &mut |_| {},
    );
    assert_eq!(out.unwrap().text, "Hi.");
}

/// The error names the problem; the megabytes read so far stay out of it.
#[test]
fn a_frame_that_never_ends_fails_with_a_short_error() {
    let endless = std::io::Cursor::new(vec![b'a'; 16 * 1024 * 1024 + 1]);
    let err = fold_sse(
        Box::new(endless),
        "gpt-5.5",
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(
        err,
        ClientError::Protocol("Stream frame exceeded maximum size".into())
    );
}

fn fold(sse: &str) -> Result<TurnOutput, ClientError> {
    fold_sse(
        Box::new(std::io::Cursor::new(sse.as_bytes().to_vec())),
        "gpt-plan",
        &CancelToken::new(),
        &mut |_| {},
    )
}

/// A loopback server that reads one POST, sends `head`, then holds the
/// connection open and silent until the returned sender is dropped.
fn silent_server(head: &'static str) -> (String, std::sync::mpsc::Sender<()>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let (hold, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() || !line.starts_with("POST ") {
                continue;
            }
            let mut len = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; len]).unwrap();
            stream.write_all(head.as_bytes()).unwrap();
            let _ = held.recv_timeout(Duration::from_secs(8));
            break;
        }
    });
    (url, hold)
}

fn loopback_opts() -> http::Opts {
    http::Opts {
        public_only: false,
        ..stream_opts(None)
    }
}

#[test]
fn a_plan_stream_has_no_overall_cap_unless_the_caller_sets_one() {
    let opts = stream_opts(None);
    assert_eq!(opts.overall, None);
    assert_eq!(opts.read, Some(Duration::from_secs(300)));
    assert!(opts.public_only);
    let limit = Some(Duration::from_secs(30));
    assert_eq!(stream_opts(limit).overall, limit);
}

#[test]
fn stop_ends_a_silent_plan_stream_at_once() {
    for head in [
        "",
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
    ] {
        let (url, _hold) = silent_server(head);
        let cancel = CancelToken::new();
        let stopper = cancel.clone();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stopper.cancel();
        });
        let got = post_stream_with(loopback_opts(), &url, "access-fake-1", "{}", &cancel)
            .and_then(|reader| fold_sse(reader, "gpt-plan", &cancel, &mut |_| {}));
        assert_eq!(got.unwrap_err(), ClientError::Cancelled);
        assert!(
            started.elapsed() < Duration::from_millis(1300),
            "{:?}",
            started.elapsed()
        );
    }
}

#[test]
fn a_plan_stream_error_holds_only_the_servers_message() {
    let created = "data: {\"type\":\"response.created\",\"response\":{\"instructions\":\"Never mention subscription_sharing_user_not_eligible.\"}}\n\n";
    let err = fold(&format!(
        "{created}data: {{\"type\":\"response.failed\",\"response\":{{\"error\":{{\"code\":\"server_error\",\"message\":\"The server had an error\"}}}}}}\n\n"
    ))
    .unwrap_err();
    assert_eq!(err.to_string(), "The server had an error");
    let busy = fold(
        "data: {\"type\":\"error\",\"code\":\"server_is_overloaded\",\"message\":\"The server is overloaded\"}",
    )
    .unwrap_err();
    assert_eq!(
        busy,
        ClientError::Server {
            status: 503,
            message: "The server is overloaded".into(),
            retry_after_secs: None,
        }
    );
    let known = fold(
        "event: error\r\ndata: {\"type\":\"error\",\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}\r\n\r\n",
    )
    .unwrap_err();
    assert!(
        matches!(known, ClientError::RateLimited { .. }),
        "{known:?}"
    );
}

#[test]
fn a_cut_off_plan_reply_is_marked_truncated_and_keeps_its_sources() {
    let item = r#"{"type":"message","content":[{"type":"output_text","text":"Half a sen","annotations":[{"type":"url_citation","url":"https://example.com/a"}]}]}"#;
    let out = fold(&format!(
        "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"Half a sen\"}}\n\n\
         data: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
         data: {{\"type\":\"response.incomplete\",\"response\":{{\"status\":\"incomplete\",\"incomplete_details\":{{\"reason\":\"max_output_tokens\"}},\"usage\":{{\"input_tokens\":3,\"output_tokens\":2}},\"output\":[{item}]}}}}\n\n"
    ))
    .unwrap();
    assert_eq!(out.text, "Half a sen");
    assert!(out.truncated);
    assert_eq!(out.truncate_reason.as_deref(), Some("max_output_tokens"));
    assert_eq!(out.sources, ["https://example.com/a"]);
    assert_eq!(out.usage.output_tokens, 2);
}
