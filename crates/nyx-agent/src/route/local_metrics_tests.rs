use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::*;
use crate::client::{CancelToken, ContentPart, InputItem, ResponsesRequest, StreamEvent};
use crate::device::usage::{GpuReader, Memory};
use crate::route::local::{ChatMessage, LocalRuntime};
use crate::route::local_http::HttpLocalRuntime;
use crate::route::local_sidecar::fake_server::read_http_request;

static SERIAL: Mutex<()> = Mutex::new(());

fn reply(stream: &mut std::net::TcpStream, code: u16, ctype: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {code} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn serve(handler: impl Fn(&str) -> (u16, &'static str, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { break };
            let Ok(req) = read_http_request(&mut stream) else {
                continue;
            };
            let (code, ctype, body) = handler(&req);
            reply(&mut stream, code, ctype, &body);
        }
    });
    base
}

fn sse(chunks: &[Value]) -> String {
    let mut out: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    out.push_str("data: [DONE]\n\n");
    out
}

#[test]
fn metrics_flag_is_added_only_where_the_engine_has_it() {
    let mut args = vec!["--jinja".to_string()];
    enable(&mut args, &BTreeSet::new());
    assert_eq!(args, ["--jinja"]);
    let help = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
    let options = super::super::local_flags::parse_options(help);
    enable(&mut args, &options);
    enable(&mut args, &options);
    assert_eq!(args, ["--jinja", "--metrics"]);
}

#[test]
fn the_meter_times_the_first_token_and_reads_live_speeds() {
    let t0 = Instant::now();
    let mut m = Meter::new(1, t0);
    let progress = json!({"choices":[{"delta":{"role":"assistant","content":null}}],
        "prompt_progress":{"total":600,"cache":100,"processed":300,"time_ms":500}});
    assert_eq!(m.chunk(&progress, t0 + Duration::from_millis(500)), None);
    assert_eq!(m.speed.phase, Phase::Prefill);
    assert_eq!(m.speed.prefill_tps, Some(400.0));

    let first = json!({"choices":[{"delta":{"reasoning_content":"hm"}}]});
    assert_eq!(m.chunk(&first, t0 + Duration::from_millis(800)), Some(800));
    assert_eq!(m.speed.phase, Phase::Decode);

    let next = json!({"choices":[{"delta":{"content":"a"}}]});
    assert_eq!(m.chunk(&next, t0 + Duration::from_millis(1300)), None);
    assert_eq!(m.speed.decode_tps, Some(2.0));

    let engine = json!({"choices":[{"delta":{"content":"b"}}],
        "timings":{"prompt_per_second":420.0,"predicted_per_second":35.5,"predicted_n":3}});
    m.chunk(&engine, t0 + Duration::from_millis(1400));
    assert_eq!(
        m.speed,
        Speed {
            phase: Phase::Decode,
            prefill_tps: Some(420.0),
            decode_tps: Some(35.5),
            ttft_ms: Some(800),
            request: 1,
            age_ms: None,
        }
    );
}

#[test]
fn a_tool_call_counts_as_the_first_token() {
    let t0 = Instant::now();
    let mut m = Meter::new(1, t0);
    let call = json!({"choices":[{"delta":{"tool_calls":[{"index":0}]}}]});
    assert_eq!(m.chunk(&call, t0 + Duration::from_millis(120)), Some(120));
}

#[test]
fn streamed_chat_and_tool_turns_are_metered_and_logged() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("nyx-ttft-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    FORCED.with(|f| f.set(true));
    LOG_DIR.with(|d| *d.borrow_mut() = Some(dir.clone()));

    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let base = serve(move |req| {
        if !req.starts_with("POST /v1/chat/completions") {
            return (200, "application/json", r#"{"n_ctx":8192}"#.into());
        }
        let body: Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        seen.lock().unwrap().push(body);
        std::thread::sleep(Duration::from_millis(30));
        let timings =
            json!({"prompt_per_second":250.0,"predicted_per_second":40.0,"predicted_n":2});
        (
            200,
            "text/event-stream",
            sse(&[
                json!({"choices":[{"delta":{"reasoning_content":"hm","content":"Hi"}}],"timings":timings}),
                json!({"choices":[{"delta":{"content":" there"},"finish_reason":"stop"}],"timings":timings}),
            ]),
        )
    });
    let rt = HttpLocalRuntime::new(&base, "t").with_display_name("My Model");
    let mut during = Vec::new();
    rt.chat_stream(
        &[ChatMessage {
            role: "user".into(),
            content: "hello".into(),
        }],
        &mut |_| during.push(live().speed),
    )
    .unwrap();
    let req = ResponsesRequest {
        model: "local".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("hello".into())],
        }],
        conversation_id: "metrics".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    rt.chat_tools_stream(&req, &CancelToken::new(), &mut |ev| {
        if matches!(ev, StreamEvent::ReasoningDelta(_)) {
            during.push(live().speed);
        }
    })
    .unwrap();
    FORCED.with(|f| f.set(false));
    LOG_DIR.with(|d| *d.borrow_mut() = None);

    assert_eq!(during.len(), 3);
    for s in &during {
        assert_eq!(s.phase, Phase::Decode);
        assert_eq!(s.prefill_tps, Some(250.0));
        assert_eq!(s.decode_tps, Some(40.0));
        assert!(s.ttft_ms.is_some_and(|ms| ms >= 30));
    }
    assert_eq!(live().speed.phase, Phase::Idle);
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    for body in asked.iter() {
        assert_eq!(body["timings_per_token"], json!(true));
        assert_eq!(body["return_progress"], json!(true));
    }
    let file = nyx_core::model_registry::store::models_dir(&dir).join(TTFT_LOG);
    let logged: Vec<Value> = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0]["ttft_ms"].as_u64(), during[0].ttft_ms);
    assert_eq!(logged[0]["prefill_tps"], json!(250.0));
    let history = crate::route::local_history::load(&dir);
    assert_eq!(history.models.len(), 1);
    assert_eq!(history.models[0].model, "My Model");
    let rates: Vec<f64> = history.models[0]
        .runs
        .iter()
        .map(|r| r.decode_tps)
        .collect();
    assert_eq!(rates, [40.0, 40.0]);
    assert_eq!(history.models[0].runs[0].ttft_ms, during[0].ttft_ms);
    let _ = std::fs::remove_dir_all(dir);
}

fn usage() -> Usage {
    Usage {
        ram: Some(Memory {
            used_mb: 4096,
            total_mb: 16384,
        }),
        vram: Some(Memory {
            used_mb: 4096,
            total_mb: 8192,
        }),
        gpu_pct: Some(70),
        reader: Some(GpuReader::Sysfs),
    }
}

#[test]
fn polling_reads_metrics_at_most_once_a_second() {
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let base = serve(move |req| {
        assert!(req.starts_with("GET /metrics?model=chat&autoload=false "));
        assert!(req.to_ascii_lowercase().contains("authorization: bearer k"));
        count.fetch_add(1, Ordering::SeqCst);
        (
            200,
            "text/plain",
            "# HELP x\nllamacpp:prompt_tokens_total 200\nllamacpp:prompt_seconds_total 0.5\nllamacpp:tokens_predicted_total 60\nllamacpp:tokens_predicted_seconds_total 2\nllamacpp:requests_processing 0\n".into(),
        )
    });
    let server = Server {
        base_url: base,
        token: "k".into(),
        routed: true,
    };
    let mut p = Poller::default();
    let t0 = Instant::now();
    let samples = std::cell::Cell::new(0);
    let read = |_: &mut Sampler| {
        samples.set(samples.get() + 1);
        usage()
    };
    let first = p.poll(&server, t0, Speed::default(), false, read);
    assert_eq!(first.speed.prefill_tps, Some(400.0));
    assert_eq!(first.speed.decode_tps, Some(30.0));
    assert_eq!(
        first.history,
        [Point {
            vram_pct: Some(50.0),
            ram_pct: Some(25.0),
            gpu_pct: Some(70)
        }]
    );
    let again = p.poll(
        &server,
        t0 + Duration::from_millis(999),
        Speed::default(),
        false,
        read,
    );
    assert_eq!(again, first);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(samples.get(), 1);
    for i in 1..70 {
        p.poll(
            &server,
            t0 + Duration::from_secs(i),
            Speed::default(),
            false,
            read,
        );
    }
    let last = p.last.unwrap().1;
    assert_eq!(last.history.len(), HISTORY);
    assert_eq!(samples.get(), 70);
}

#[test]
fn slots_stand_in_while_busy_when_metrics_are_off() {
    let polls = Arc::new(AtomicUsize::new(0));
    let count = polls.clone();
    let base = serve(move |req| {
        if req.starts_with("GET /metrics") {
            return (501, "application/json", "{}".into());
        }
        let n = count.fetch_add(1, Ordering::SeqCst) as u64;
        (
            200,
            "application/json",
            json!([{"id":0,"id_task":7,"is_processing":true,"n_prompt_tokens_processed":50,
                "next_token":[{"n_decoded": 10 + 20 * n}]}])
            .to_string(),
        )
    });
    let server = Server {
        base_url: base,
        token: "k".into(),
        routed: false,
    };
    let mut p = Poller::default();
    let t0 = Instant::now();
    p.poll(&server, t0, Speed::default(), false, |_| usage());
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    let one = p.poll(
        &server,
        t0 + Duration::from_secs(1),
        Speed::default(),
        true,
        |_| usage(),
    );
    assert_eq!(one.processing, 1);
    let two = p.poll(
        &server,
        t0 + Duration::from_secs(2),
        Speed::default(),
        true,
        |_| usage(),
    );
    assert_eq!(two.speed.decode_tps, Some(20.0));
}

#[test]
fn only_a_metered_streams_last_timings_count_as_final() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mid = json!({"choices":[{"delta":{"content":"a"},"finish_reason":null}],"timings":{}});
    assert!(final_timings(&mid));
    let _r = Request::begin(true, None);
    sent();
    assert!(!final_timings(&mid));
    assert!(final_timings(
        &json!({"choices":[{"finish_reason":"stop"}]})
    ));
    assert!(final_timings(&json!({"choices":[]})));
}
