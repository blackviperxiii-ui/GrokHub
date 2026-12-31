use super::*;
use base64::Engine;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::sync::Mutex;

const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 0xff, 0xd9];

fn jpeg() -> String {
    base64::engine::general_purpose::STANDARD.encode(JPEG)
}

#[derive(Default)]
struct State {
    detections: VecDeque<(u16, String)>,
    verdicts: VecDeque<String>,
    model: String,
    requests: Vec<String>,
    images: Vec<Vec<u8>>,
    image_urls: Vec<String>,
    vlm_bodies: Vec<Value>,
}

struct Fake {
    port: u16,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Fake {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State {
            model: "/models/Qwen3-VL-8B-Instruct-Q4_K_M.gguf".into(),
            ..State::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, done) = (state.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => handle(stream, &s),
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Self {
            port,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn push(&self, score: f64) {
        let detections = if score == 0.0 {
            json!([])
        } else {
            json!([["failure", score, [10, 10, 5, 5]]])
        };
        self.state
            .lock()
            .unwrap()
            .detections
            .push_back((200, json!({"detections": detections}).to_string()));
    }

    fn config(&self, vlm: Option<&str>) -> VisionConfig {
        VisionConfig {
            enabled: true,
            obico_port: self.port,
            docker_bridge: false,
            vlm: vlm.map(|model| VisionModelConfig {
                model: model.into(),
                port: self.port,
            }),
        }
    }

    fn requests(&self) -> usize {
        self.state.lock().unwrap().requests.len()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

fn request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut len = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    (first.trim().to_string(), body)
}

fn fetch(url: &str) -> Vec<u8> {
    let parsed = url::Url::parse(url).unwrap();
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let mut stream = TcpStream::connect(("127.0.0.1", parsed.port().unwrap())).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        parsed.path()
    )
    .unwrap();
    let mut out = Vec::new();
    stream.read_to_end(&mut out).unwrap();
    out
}

fn handle(mut stream: TcpStream, state: &Mutex<State>) {
    let (first, body) = request(&mut stream);
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let parsed = url::Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
    let mut s = state.lock().unwrap();
    s.requests.push(format!("{method} {}", parsed.path()));
    let (status, reply) = match (method, parsed.path()) {
        ("GET", "/p/") => {
            let image = parsed
                .query_pairs()
                .find(|(k, _)| k == "img")
                .map(|(_, v)| v.into_owned())
                .unwrap();
            let response = fetch(&image);
            let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let headers = String::from_utf8_lossy(&response[..split]).to_lowercase();
            assert!(headers.starts_with("http/1.1 200 ok"));
            assert!(headers.contains("content-type: image/jpeg"));
            s.images.push(response[split + 4..].to_vec());
            s.image_urls.push(image);
            s.detections
                .pop_front()
                .unwrap_or((200, json!({"detections": []}).to_string()))
        }
        ("GET", "/v1/models") => (200, json!({"data": [{"id": s.model}]}).to_string()),
        ("POST", "/v1/chat/completions") => {
            s.vlm_bodies.push(serde_json::from_slice(&body).unwrap());
            let verdict = s.verdicts.pop_front().unwrap();
            (
                200,
                json!({"choices": [{"message": {"content": verdict}}]}).to_string(),
            )
        }
        _ => (404, "{}".into()),
    };
    // Client may hang up once it has the status line; BrokenPipe is fine.
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

fn printing(file: &str) -> VisionJob {
    VisionJob {
        state: "printing".into(),
        file: Some(file.into()),
        progress_pct: Some(20.0),
        layer: Some(5),
    }
}

fn warm(guard: &mut VisionGuard) {
    assert!(guard.observe(&printing("plate.gcode")));
    for _ in 0..30 {
        let status = guard.frame(&jpeg()).unwrap();
        assert_eq!(status.alert, None);
    }
}

#[test]
fn disabled_by_default_and_first_thirty_frames_are_ignored() {
    let fake = Fake::new();
    let mut disabled = VisionGuard::default();
    assert!(!disabled.status().enabled);
    assert!(!disabled.observe(&printing("plate.gcode")));
    disabled.config = VisionConfig {
        enabled: false,
        ..fake.config(None)
    };
    for _ in 0..40 {
        assert_eq!(disabled.frame(&jpeg()).unwrap().frames, 0);
    }
    assert_eq!(fake.requests(), 0);

    let mut guard = VisionGuard::new(fake.config(None)).unwrap();
    fake.push(0.9);
    warm(&mut guard);
    assert_eq!(fake.requests(), 0);
    let status = guard.frame(&jpeg()).unwrap();
    assert_eq!(status.frames, 31);
    assert_eq!(status.consecutive, 1);
    assert_eq!(status.alert, None);
    let s = fake.state.lock().unwrap();
    assert_eq!(s.images, vec![JPEG.to_vec()]);
    let old = s.image_urls[0].clone();
    drop(s);
    let parsed = url::Url::parse(&old).unwrap();
    assert!(TcpStream::connect(("127.0.0.1", parsed.port().unwrap())).is_err());
}

#[test]
fn alerts_only_after_two_consecutive_flagged_frames() {
    let fake = Fake::new();
    let mut guard = VisionGuard::new(fake.config(None)).unwrap();
    warm(&mut guard);
    for score in [0.9, 0.1, 0.9] {
        fake.push(score);
        assert_eq!(guard.frame(&jpeg()).unwrap().alert, None);
    }
    fake.state
        .lock()
        .unwrap()
        .detections
        .push_back((503, "{}".into()));
    assert!(guard.frame(&jpeg()).is_err());
    assert_eq!(guard.status().consecutive, 0);

    fake.push(0.8);
    assert_eq!(guard.frame(&jpeg()).unwrap().alert, None);
    fake.push(0.95);
    let alert = guard.frame(&jpeg()).unwrap().alert.unwrap();
    assert_eq!(alert.file.as_deref(), Some("plate.gcode"));
    assert_eq!(alert.score, 0.95);
    assert_eq!(alert.verdict, None);

    fake.push(0.9);
    assert_eq!(guard.frame(&jpeg()).unwrap().alert, Some(alert));
    guard.dismiss();
    assert_eq!(guard.status().alert, None);

    fake.push(0.9);
    guard.frame(&jpeg()).unwrap();
    fake.push(0.9);
    assert!(guard.frame(&jpeg()).unwrap().alert.is_some());
    assert!(guard.observe(&printing("next.gcode")));
    assert_eq!(guard.status().frames, 0);
    assert_eq!(guard.status().alert, None);
}

#[test]
fn local_vision_model_gives_a_structured_second_opinion() {
    let fake = Fake::new();
    let mut guard = VisionGuard::new(fake.config(Some("Qwen3-VL-8B-Instruct-Q4_K_M"))).unwrap();
    warm(&mut guard);

    fake.push(0.0);
    guard.frame(&jpeg()).unwrap();
    assert!(fake.state.lock().unwrap().vlm_bodies.is_empty());

    {
        let mut s = fake.state.lock().unwrap();
        s.verdicts.extend([
            r#"{"verdict":"failure","reason":"Loose filament above the part."}"#.to_string(),
            r#"{"verdict":"clear","reason":"The part looks intact."}"#.to_string(),
            r#"{"verdict":"failure","reason":"The part has detached."}"#.to_string(),
            "not json".to_string(),
        ]);
    }
    fake.push(0.9);
    assert_eq!(guard.frame(&jpeg()).unwrap().consecutive, 1);
    fake.push(0.9);
    let cleared = guard.frame(&jpeg()).unwrap();
    assert_eq!(cleared.consecutive, 0);
    assert_eq!(cleared.verdict.unwrap().verdict, VerdictKind::Clear);

    fake.push(0.9);
    guard.frame(&jpeg()).unwrap();
    fake.push(0.9);
    let alert = guard.frame(&jpeg()).unwrap().alert.unwrap();
    assert_eq!(
        alert.vlm_error.as_deref(),
        Some("The local vision model returned an invalid JSON verdict.")
    );

    let s = fake.state.lock().unwrap();
    let body = &s.vlm_bodies[0];
    assert_eq!(
        body["messages"][0]["content"][0]["image_url"]["url"],
        format!("data:image/jpeg;base64,{}", jpeg())
    );
    assert_eq!(body["response_format"]["type"], "json_schema");
    drop(s);

    guard.dismiss();
    fake.state.lock().unwrap().model = "Qwen3.6-35B-A3B-UD-Q4_K_M.gguf".into();
    fake.push(0.9);
    let mismatch = guard.frame(&jpeg()).unwrap();
    assert!(mismatch
        .vlm_error
        .unwrap()
        .contains("isn't serving Qwen3-VL-8B-Instruct-Q4_K_M"));

    let mut second = VisionGuard::new(fake.config(Some("qwen3.6-35b-a3b"))).unwrap();
    warm(&mut second);
    for _ in 0..2 {
        fake.push(0.9);
        fake.state.lock().unwrap().verdicts.push_back(
            "```json\n{\"verdict\":\"failure\",\"reason\":\"Spaghetti on the bed.\"}\n```".into(),
        );
        second.frame(&jpeg()).unwrap();
    }
    assert_eq!(
        second.status().alert.unwrap().verdict,
        Some(VisionVerdict {
            verdict: VerdictKind::Failure,
            reason: "Spaghetti on the bed.".into()
        })
    );
}

#[test]
fn a_served_model_is_found_by_file_path_or_alias_and_never_by_another_name() {
    let ids = ["/m/other-7b.gguf", "/m/Eyes-8B-Instruct-Q4_K_M.gguf"];
    assert_eq!(served(&ids, "Eyes-8B-Instruct-Q4_K_M"), Some(ids[1]));
    assert_eq!(served(&ids, "eyes-8b"), Some(ids[1]));
    assert_eq!(
        served(&["maker/eyes-8b"], "Eyes-8B-Instruct-Q4_K_M"),
        Some("maker/eyes-8b")
    );
    assert_eq!(served(&["eyes:8b"], "eyes:8b"), Some("eyes:8b"));
    assert_eq!(
        served(&["eyes-8b", "eyes-8b-q8"], "eyes-8b-q8"),
        Some("eyes-8b-q8")
    );
    assert_eq!(served(&["eyes-80b"], "eyes-8"), None);
    assert_eq!(served(&["", "other"], "eyes-8b"), None);
}

#[test]
fn a_model_with_a_maker_is_never_swapped_for_another_makers() {
    let ids = ["vendor-a/eyes:8b", "vendor-b/eyes:8b"];
    assert_eq!(served(&ids, "vendor-b/eyes:8b"), Some(ids[1]));
    assert_eq!(served(&ids[..1], "vendor-b/eyes:8b"), None);
    // Ollama puts the registry in front of a model from another one.
    assert_eq!(
        served(&["hf.co/Vendor-B/eyes:8b"], "vendor-b/eyes:8b"),
        Some("hf.co/Vendor-B/eyes:8b")
    );
}

#[test]
fn a_blank_model_name_is_refused() {
    let config = |model: &str| VisionConfig {
        enabled: true,
        vlm: Some(VisionModelConfig {
            model: model.into(),
            port: 8080,
        }),
        ..VisionConfig::default()
    };
    assert_eq!(
        config(" ").validate().unwrap_err(),
        "Choose the vision model again."
    );
    assert!(config("eyes\n8b").validate().is_err());
    assert_eq!(config("eyes-8b").validate(), Ok(()));
}

#[test]
fn pauses_preserve_warmup_and_finished_prints_reset_it() {
    let fake = Fake::new();
    let mut guard = VisionGuard::new(fake.config(None)).unwrap();
    warm(&mut guard);
    fake.push(0.9);
    guard.frame(&jpeg()).unwrap();

    let mut paused = printing("plate.gcode");
    paused.state = "paused".into();
    assert!(!guard.observe(&paused));
    assert_eq!(guard.status().frames, 31);
    assert_eq!(guard.status().consecutive, 0);

    let mut restarted = printing("plate.gcode");
    restarted.progress_pct = Some(1.0);
    restarted.layer = Some(1);
    assert!(guard.observe(&restarted));
    assert_eq!(guard.status().frames, 0);

    warm(&mut guard);
    let mut done = printing("plate.gcode");
    done.state = "finished".into();
    assert!(!guard.observe(&done));
    assert_eq!(guard.status().frames, 0);
}

#[test]
fn snapshot_server_rejects_other_paths() {
    let server = JpegServer::start(JPEG.to_vec(), false).unwrap();
    let parsed = url::Url::parse(&server.url).unwrap();
    let wrong = format!("http://127.0.0.1:{}/other.jpg", parsed.port().unwrap());
    assert!(fetch(&wrong).starts_with(b"HTTP/1.1 404 Not Found"));
    assert!(!server.served.load(Ordering::SeqCst));
    assert!(fetch(&server.url).ends_with(JPEG));
    assert!(server.served.load(Ordering::SeqCst));
}

#[test]
fn probe_detector_succeeds_when_something_listens() {
    let fake = Fake::new();
    probe_detector(fake.port).expect("listening port should answer");
}

#[test]
fn probe_detector_fails_when_nothing_listens() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let error = probe_detector(port).expect_err("closed port should fail");
    assert!(
        error.starts_with("Couldn't reach the local Obico detector:"),
        "{error}"
    );
}

#[test]
fn probe_detector_rejects_port_zero() {
    assert_eq!(
        probe_detector(0).unwrap_err(),
        "Enter a local port between 1 and 65535."
    );
}
