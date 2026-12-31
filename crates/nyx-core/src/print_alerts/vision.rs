//! Opt-in print failure detection through separate local Obico and vision-model servers.
//! This module only reports findings; printer controls keep their own approval flow.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const WARMUP_FRAMES: u32 = 30;
/// Obico's warning score: the sum of the confidences of a frame's failure boxes.
const FAILURE_SCORE: f64 = 0.78;
const RESPONSE_CAP: u64 = 1024 * 1024;
/// How long a turn-on detector probe may wait for a TCP answer on loopback.
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);

/// Quick loopback check that something is listening on the detector port.
/// Does not run a detection; used so Print Lab can warn before the next print.
pub fn probe_detector(port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("Enter a local port between 1 and 65535.".into());
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("Couldn't reach the local Obico detector: {error}")),
    }
}

/// `id` in lower case, without its folder and `.gguf`. A local server names a
/// model by its path, its file, or a shorter alias.
fn model_key(id: &str) -> String {
    let id = id.trim().to_ascii_lowercase();
    let name = id.rsplit(['/', '\\']).next().unwrap_or("");
    name.trim_end_matches(".gguf").to_string()
}

/// `long` is `short`, or `short` followed by more of the name, such as a
/// quantization.
fn extends(long: &str, short: &str) -> bool {
    !short.is_empty()
        && long
            .strip_prefix(short)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
}

/// The id under which a server serves `model`. A name with its maker in front
/// (`maker/model:tag`) has to match whole, since two makers can use one name.
/// Any other matches by file name, then by a longer or shorter form of it.
fn served<'a>(ids: &[&'a str], model: &str) -> Option<&'a str> {
    let full = model.trim().to_ascii_lowercase();
    if full.contains('/') {
        return ids
            .iter()
            .find(|id| {
                id.to_ascii_lowercase()
                    .strip_suffix(&full)
                    .is_some_and(|front| front.is_empty() || front.ends_with('/'))
            })
            .copied();
    }
    let want = model_key(model);
    ids.iter()
        .find(|id| model_key(id) == want)
        .or_else(|| {
            ids.iter().find(|id| {
                let id = model_key(id);
                extends(&id, &want) || extends(&want, &id)
            })
        })
        .copied()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VisionModelConfig {
    /// An installed model's name, or the name its server gives it.
    pub model: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct VisionConfig {
    pub enabled: bool,
    pub obico_port: u16,
    pub docker_bridge: bool,
    pub vlm: Option<VisionModelConfig>,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            obico_port: 3333,
            docker_bridge: false,
            vlm: None,
        }
    }
}

impl VisionConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.obico_port == 0 || self.vlm.as_ref().is_some_and(|v| v.port == 0) {
            return Err("Enter a local port between 1 and 65535.".into());
        }
        if self.vlm.as_ref().is_some_and(|v| {
            model_key(&v.model).is_empty()
                || v.model.len() > 512
                || v.model.chars().any(char::is_control)
        }) {
            return Err("Choose the vision model again.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Failure,
    Clear,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisionVerdict {
    pub verdict: VerdictKind,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionAlert {
    pub id: u64,
    pub file: Option<String>,
    pub score: f64,
    pub verdict: Option<VisionVerdict>,
    pub vlm_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionStatus {
    pub enabled: bool,
    pub frames: u32,
    pub warmup_frames: u32,
    pub consecutive: u32,
    pub score: Option<f64>,
    pub verdict: Option<VisionVerdict>,
    pub vlm_error: Option<String>,
    pub alert: Option<VisionAlert>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionJob {
    pub state: String,
    pub file: Option<String>,
    pub progress_pct: Option<f32>,
    pub layer: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct VisionGuard {
    config: VisionConfig,
    frames: u32,
    consecutive: u32,
    score: Option<f64>,
    verdict: Option<VisionVerdict>,
    vlm_error: Option<String>,
    alert: Option<VisionAlert>,
    next_alert: u64,
    job: Option<VisionJob>,
}

impl VisionGuard {
    pub fn new(config: VisionConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            ..Self::default()
        })
    }

    pub fn status(&self) -> VisionStatus {
        VisionStatus {
            enabled: self.config.enabled,
            frames: self.frames,
            warmup_frames: WARMUP_FRAMES,
            consecutive: self.consecutive,
            score: self.score,
            verdict: self.verdict.clone(),
            vlm_error: self.vlm_error.clone(),
            alert: self.alert.clone(),
        }
    }

    fn reset_job(&mut self) {
        self.frames = 0;
        self.consecutive = 0;
        self.score = None;
        self.verdict = None;
        self.vlm_error = None;
        self.alert = None;
        self.job = None;
    }

    /// Follow the printer's job. Returns true while frames should be captured.
    pub fn observe(&mut self, job: &VisionJob) -> bool {
        if !self.config.enabled {
            return false;
        }
        match job.state.as_str() {
            "printing" => {
                if let Some(previous) = &self.job {
                    let restarted = previous
                        .progress_pct
                        .zip(job.progress_pct)
                        .is_some_and(|(a, b)| b + 1.0 < a)
                        || previous.layer.zip(job.layer).is_some_and(|(a, b)| b < a);
                    if previous.file != job.file || restarted {
                        self.reset_job();
                    }
                }
                self.job = Some(job.clone());
                true
            }
            "idle" | "finished" | "stopped" => {
                self.reset_job();
                false
            }
            _ => {
                // A pause keeps the job's warm-up and alert, but breaks the streak.
                self.consecutive = 0;
                false
            }
        }
    }

    pub fn interrupt(&mut self) {
        self.consecutive = 0;
    }

    pub fn dismiss(&mut self) {
        self.alert = None;
        self.consecutive = 0;
    }

    /// Process one captured JPEG, encoded as base64.
    pub fn frame(&mut self, jpeg: &str) -> Result<VisionStatus, String> {
        if !self.config.enabled {
            return Ok(self.status());
        }
        let result = self.process(jpeg);
        if result.is_err() {
            self.interrupt();
        }
        result.map(|()| self.status())
    }

    fn process(&mut self, jpeg: &str) -> Result<(), String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(jpeg)
            .map_err(|_| "The camera snapshot isn't a valid JPEG.".to_string())?;
        if bytes.len() > 4 * 1024 * 1024
            || !bytes.starts_with(&[0xff, 0xd8, 0xff])
            || !bytes.ends_with(&[0xff, 0xd9])
        {
            return Err("The camera snapshot isn't a valid JPEG.".into());
        }
        self.frames = self.frames.saturating_add(1);
        if self.frames <= WARMUP_FRAMES {
            return Ok(());
        }

        let server = JpegServer::start(bytes, self.config.docker_bridge)?;
        let image: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("img", &server.url)
            .finish();
        let client = local_client(Duration::from_secs(15));
        let endpoint = format!("http://127.0.0.1:{}/p/?{image}", self.config.obico_port);
        crate::offline::check_url(&endpoint).map_err(|e| e.to_string())?;
        let response = client
            .get(&endpoint)
            .call()
            .map_err(|e| format!("Couldn't reach the local Obico detector: {e}"))?;
        let body = read_json(response, "Obico")?;
        let served = server.served.load(Ordering::SeqCst);
        drop(server);
        if !served {
            return Err(
                "Obico didn't download the camera snapshot. Check the Docker network setting."
                    .into(),
            );
        }
        let score = parse_detections(&body)?;
        self.score = Some(score);
        self.verdict = None;
        self.vlm_error = None;

        let mut flagged = score >= FAILURE_SCORE;
        if flagged {
            if let Some(vlm) = &self.config.vlm {
                match second_opinion(vlm, jpeg) {
                    Ok(verdict) => {
                        flagged = verdict.verdict != VerdictKind::Clear;
                        self.verdict = Some(verdict);
                    }
                    Err(error) => self.vlm_error = Some(error),
                }
            }
        }

        if flagged {
            self.consecutive = self.consecutive.saturating_add(1);
        } else {
            self.consecutive = 0;
        }
        if self.consecutive >= 2 && self.alert.is_none() {
            self.next_alert += 1;
            self.alert = Some(VisionAlert {
                id: self.next_alert,
                file: self.job.as_ref().and_then(|j| j.file.clone()),
                score,
                verdict: self.verdict.clone(),
                vlm_error: self.vlm_error.clone(),
            });
        }
        Ok(())
    }
}

fn parse_detections(body: &Value) -> Result<f64, String> {
    let invalid = || "Obico returned an invalid detection result.".to_string();
    let detections = body
        .get("detections")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let mut score = 0.0;
    for detection in detections {
        let fields = detection.as_array().ok_or_else(invalid)?;
        let label = fields.first().and_then(Value::as_str).ok_or_else(invalid)?;
        let confidence = fields
            .get(1)
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite() && (0.0..=1.0).contains(c))
            .ok_or_else(invalid)?;
        if label == "failure" {
            score += confidence;
        }
    }
    Ok(score)
}

fn local_client(timeout: Duration) -> crate::http::Agent {
    crate::http::agent(crate::http::Opts {
        connect: Duration::from_secs(2),
        read: Some(timeout),
        overall: Some(timeout),
        redirects: 0,
        resolve: Some(crate::http::loopback_only_resolve),
        ..Default::default()
    })
}

fn read_json(response: crate::http::Response, service: &str) -> Result<Value, String> {
    if !(200..300).contains(&response.status()) {
        return Err(format!("{service} answered HTTP {}.", response.status()));
    }
    let mut body = Vec::new();
    response
        .into_reader()
        .take(RESPONSE_CAP + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("Couldn't read {service}'s answer: {e}"))?;
    if body.len() as u64 > RESPONSE_CAP {
        return Err(format!("{service}'s answer is too large."));
    }
    serde_json::from_slice(&body).map_err(|_| format!("{service} returned invalid JSON."))
}

fn second_opinion(config: &VisionModelConfig, jpeg: &str) -> Result<VisionVerdict, String> {
    let base = format!("http://127.0.0.1:{}", config.port);
    crate::offline::check_url(&base).map_err(|e| e.to_string())?;
    let client = local_client(Duration::from_secs(90));
    let models = client
        .get(&format!("{base}/v1/models"))
        .call()
        .map_err(|e| format!("Couldn't reach the local vision model: {e}"))?;
    let models = read_json(models, "The local vision model")?;
    let ids: Vec<&str> = models["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str())
        .collect();
    let model = served(&ids, &config.model).ok_or_else(|| {
        format!(
            "The local server on port {} isn't serving {}.",
            config.port, config.model
        )
    })?;
    let body = json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{jpeg}")}},
                {"type": "text", "text": "Inspect this 3D printer camera image. Look for spaghetti, detached parts, blobs, or other print failures. Reply only with a JSON object: {\"verdict\":\"failure\"|\"clear\"|\"uncertain\",\"reason\":\"one short sentence\"}."}
            ]
        }],
        "temperature": 0,
        "max_tokens": 256,
        "chat_template_kwargs": {"enable_thinking": false},
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "print_failure",
                "strict": true,
                "schema": {
                    "type": "object",
                    "properties": {
                        "verdict": {"type": "string", "enum": ["failure", "clear", "uncertain"]},
                        "reason": {"type": "string"}
                    },
                    "required": ["verdict", "reason"],
                    "additionalProperties": false
                }
            }
        }
    });
    let response = client
        .post(&format!("{base}/v1/chat/completions"))
        .send_json(body)
        .map_err(|e| format!("The local vision model didn't answer: {e}"))?;
    let reply = read_json(response, "The local vision model")?;
    let text = reply["choices"][0]["message"]["content"]
        .as_str()
        .ok_or("The local vision model returned no verdict.")?;
    parse_verdict(text)
}

fn parse_verdict(text: &str) -> Result<VisionVerdict, String> {
    let mut text = text.trim();
    if text.starts_with("<think>") {
        if let Some((_, rest)) = text.split_once("</think>") {
            text = rest.trim();
        }
    }
    if let Some(inner) = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|s| s.trim_end().strip_suffix("```"))
    {
        text = inner.trim();
    }
    let mut verdict: VisionVerdict = serde_json::from_str(text)
        .map_err(|_| "The local vision model returned an invalid JSON verdict.".to_string())?;
    verdict.reason = verdict
        .reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(400)
        .collect();
    Ok(verdict)
}

/// Serves one JPEG for the duration of one Obico request.
struct JpegServer {
    url: String,
    stop: Arc<AtomicBool>,
    served: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl JpegServer {
    fn start(jpeg: Vec<u8>, docker_bridge: bool) -> Result<Self, String> {
        let (bind, advertised): (IpAddr, Option<String>) = if !docker_bridge {
            (Ipv4Addr::LOCALHOST.into(), None)
        } else if cfg!(target_os = "linux") {
            let bridge = if_addrs::get_if_addrs()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|i| i.name == "docker0" && i.ip().is_ipv4())
                .map(|i| i.ip())
                .ok_or("Docker's docker0 bridge wasn't found. Run Obico with --network host.")?;
            (bridge, None)
        } else {
            // Docker Desktop forwards host.docker.internal to the host.
            (
                Ipv4Addr::UNSPECIFIED.into(),
                Some("host.docker.internal".into()),
            )
        };
        let listener = TcpListener::bind((bind, 0))
            .map_err(|e| format!("Couldn't serve the camera snapshot: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let path = format!("/{}.jpg", hex::encode(random));
        let host = advertised.unwrap_or_else(|| bind.to_string());
        let url = format!("http://{host}:{port}{path}");
        let stop = Arc::new(AtomicBool::new(false));
        let served = Arc::new(AtomicBool::new(false));
        let (stop2, served2) = (stop.clone(), served.clone());
        let thread = std::thread::Builder::new()
            .name("print-vision-jpeg".into())
            .spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            serve(stream, &path, &jpeg, &served2);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url,
            stop,
            served,
            thread: Some(thread),
        })
    }
}

impl Drop for JpegServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(mut stream: TcpStream, path: &str, jpeg: &[u8], served: &AtomicBool) {
    // Accepted sockets can inherit nonblocking mode on some systems.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut request = Vec::new();
    let mut buf = [0u8; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        if left.is_zero() || request.len() > 8192 || stream.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    let first = String::from_utf8_lossy(&request);
    let mut parts = first.lines().next().unwrap_or("").split_whitespace();
    let ok = parts.next() == Some("GET") && parts.next() == Some(path);
    if !ok {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        jpeg.len()
    );
    // Mark before writing: Obico can answer as soon as it receives the image.
    served.store(true, Ordering::SeqCst);
    let sent = stream
        .write_all(header.as_bytes())
        .and_then(|()| stream.write_all(jpeg))
        .and_then(|()| stream.flush())
        .is_ok();
    if !sent {
        served.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
#[path = "vision_tests.rs"]
mod tests;
