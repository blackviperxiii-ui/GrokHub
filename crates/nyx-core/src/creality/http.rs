//! The fleet's HTTP: one request to a printer on this network, never retried.

use std::io::Read;
use std::net::IpAddr;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::Value;

use super::control::ControlError;
use crate::http::{self, Error, TransportKind};

const CONNECT: Duration = Duration::from_millis(800);
const READ: Duration = Duration::from_secs(5);
/// Moonraker answers a command once it is done, homing and pausing included.
const ACT: Duration = Duration::from_secs(60);
/// A large sliced file over Wi-Fi.
const UPLOAD: Duration = Duration::from_secs(600);
const BODY_CAP: u64 = 4 * 1024 * 1024;

fn agent(overall: Duration) -> http::Agent {
    // No redirects: a redirect could carry the request (and an API key) off
    // this network.
    http::agent(http::Opts {
        connect: CONNECT,
        read: Some(overall),
        overall: Some(overall),
        redirects: 0,
        ..http::Opts::default()
    })
}

fn url(ip: IpAddr, port: u16, path: &str) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}{path}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}{path}"),
    }
}

/// `path`'s JSON body, or `None` for no answer, a 3xx/4xx/5xx or not JSON.
pub(super) fn get(ip: IpAddr, port: u16, path: &str, key: Option<&str>) -> Option<Value> {
    let mut req = agent(READ).get(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let resp = req.call().ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut body = String::new();
    resp.into_reader()
        .take(BODY_CAP)
        .read_to_string(&mut body)
        .ok()?;
    serde_json::from_str(&body).ok()
}

/// Copy `path`'s body to `out`, up to `cap` bytes. Returns how many.
pub(super) fn copy(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    cap: u64,
    out: &mut dyn std::io::Write,
) -> Result<u64, String> {
    let mut req = agent(UPLOAD).get(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let resp = req
        .call()
        .map_err(|_| "The printer didn't send the file.".to_string())?;
    if !(200..300).contains(&resp.status()) {
        return Err("The printer didn't send the file.".into());
    }
    let copied = std::io::copy(&mut resp.into_reader().take(cap + 1), out)
        .map_err(|e| format!("The file didn't copy: {e}"))?;
    if copied > cap {
        return Err("That file is too large to copy.".into());
    }
    Ok(copied)
}

/// What a printer's `GET /info` says about itself.
#[derive(Default)]
pub(super) struct Info {
    pub mac: Option<String>,
    pub model: Option<String>,
}

pub(super) fn info(ip: IpAddr, port: u16) -> Info {
    let body = get(ip, port, "/info", None).unwrap_or_default();
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Info {
        mac: text("mac").map(|m| m.to_ascii_lowercase()),
        model: text("model"),
    }
}

/// POST once. An answer that never came may still have been acted on.
pub(super) fn post(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    body: Option<&Value>,
) -> Result<(), ControlError> {
    let mut req = agent(ACT).post(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let sent = match body {
        Some(body) => req.send_json(body),
        None => req.send_bytes(&[]),
    };
    answered(sent.map(|r| r.status()))
}

/// Send `bytes` as the `file` part of a form, with `fields` beside it.
pub(super) fn upload(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    fields: &[(&str, &str)],
    name: &str,
    bytes: &[u8],
) -> Result<(), ControlError> {
    let mut mark = [0u8; 16];
    getrandom::fill(&mut mark).map_err(|e| ControlError::not_sent(e.to_string()))?;
    let mark = format!("nyx-{}", hex::encode(mark));
    let mut body = Vec::with_capacity(bytes.len() + 1024);
    for (field, value) in fields {
        body.extend_from_slice(
            format!(
                "--{mark}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{mark}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{mark}--\r\n").as_bytes());
    let mut req = agent(UPLOAD).post(&url(ip, port, path)).header(
        "Content-Type",
        &format!("multipart/form-data; boundary={mark}"),
    );
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    answered(req.send_bytes(&body).map(|r| r.status()))
}

fn answered(sent: Result<u16, Error>) -> Result<(), ControlError> {
    match sent {
        Ok(200..=299) => Ok(()),
        Ok(code) => Err(ControlError::refused(format!(
            "the printer answered HTTP {code}"
        ))),
        // Turned away at the door: wrong address, key or state.
        Err(Error::Status { code, .. }) if matches!(code, 401 | 403 | 404 | 409) => Err(
            ControlError::refused(format!("the printer refused it (HTTP {code})")),
        ),
        // Klipper answers an error after the lines before it already ran.
        Err(Error::Status { code, body, .. }) => Err(ControlError::unknown(format!(
            "the printer answered with an error (HTTP {code}): {}",
            body.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(200)
                .collect::<String>()
        ))),
        Err(Error::Transport {
            kind: TransportKind::Dns | TransportKind::Connect,
            ..
        }) => Err(ControlError::not_sent("the printer did not answer")),
        Err(Error::Transport { .. }) => Err(ControlError::unknown(
            "the printer took the request and never answered",
        )),
    }
}

/// `raw` as one path segment or query value.
pub(super) fn encode(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

const CAMERA_PORT: u16 = 8000;
const SDP_CAP: usize = 64 * 1024;
const MAX_CACHED_TOKENS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CameraTokenKey {
    ip: IpAddr,
    stock_port: u16,
    camera_port: u16,
}

static CAMERA_TOKENS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<CameraTokenKey, super::stock::CameraToken>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn cached_camera_token(key: &CameraTokenKey) -> Option<super::stock::CameraToken> {
    CAMERA_TOKENS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
}

fn store_camera_token(key: CameraTokenKey, token: super::stock::CameraToken) {
    let mut cache = CAMERA_TOKENS.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= MAX_CACHED_TOKENS && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, token);
}

fn clear_camera_token(key: &CameraTokenKey) {
    CAMERA_TOKENS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

enum OfferAttempt {
    Answer(String),
    TokenRejected(String),
    Failed(String),
}

fn body_has_token_error(body: &str) -> bool {
    body.to_ascii_lowercase().contains("token error")
}

/// Exchange a receive-only WebRTC offer with a saved printer's camera.
pub fn camera_offer(target: &super::Target, offer: &str) -> Result<String, String> {
    camera_offer_at(target, offer, CAMERA_PORT)
}

pub(super) fn camera_offer_at(
    target: &super::Target,
    offer: &str,
    port: u16,
) -> Result<String, String> {
    let super::Link::Lan { ip, ports } = &target.link else {
        return Err("The chamber camera needs a network printer.".into());
    };
    if !crate::print_alerts::is_lan_ip(ip) {
        return Err("Only printers on this network can be used.".into());
    }
    if offer.len() > SDP_CAP || !offer.starts_with("v=0") {
        return Err("The camera offer isn't valid.".into());
    }
    let offer = numeric_camera_candidates(offer, *ip, port);
    let cache_key = CameraTokenKey {
        ip: *ip,
        stock_port: ports.stock,
        camera_port: port,
    };
    let cached = cached_camera_token(&cache_key);
    match send_camera_offer(*ip, port, &offer, cached.as_ref()) {
        OfferAttempt::Answer(sdp) => Ok(sdp),
        OfferAttempt::Failed(err) => Err(err),
        OfferAttempt::TokenRejected(err) => {
            let Some(fresh) = super::stock::camera_token(*ip, ports.stock) else {
                if cached.is_some() {
                    clear_camera_token(&cache_key);
                }
                return Err(err);
            };
            store_camera_token(cache_key, fresh.clone());
            match send_camera_offer(*ip, port, &offer, Some(&fresh)) {
                OfferAttempt::Answer(sdp) => Ok(sdp),
                OfferAttempt::TokenRejected(retry_err) => {
                    clear_camera_token(&cache_key);
                    Err(retry_err)
                }
                OfferAttempt::Failed(retry_err) => Err(retry_err),
            }
        }
    }
}

fn send_camera_offer(
    ip: IpAddr,
    port: u16,
    offer: &str,
    token: Option<&super::stock::CameraToken>,
) -> OfferAttempt {
    let payload = match token {
        Some(tok) => serde_json::json!({"type": "offer", "sdp": offer, "token": tok.as_str()}),
        None => serde_json::json!({"type": "offer", "sdp": offer}),
    };
    let body = match serde_json::to_vec(&payload) {
        Ok(body) => body,
        Err(e) => return OfferAttempt::Failed(e.to_string()),
    };
    let response = match agent(READ)
        .post(&url(ip, port, "/call/webrtc_local"))
        // Creality's camera service expects this literal content type.
        .header("Content-Type", "plain/text")
        .send_string(&STANDARD.encode(body))
    {
        Ok(response) => response,
        Err(Error::Status { code, body, .. }) => {
            let msg = format!("The chamber camera answered HTTP {code}.");
            return if code == 400 || body_has_token_error(&body) {
                OfferAttempt::TokenRejected(msg)
            } else {
                OfferAttempt::Failed(msg)
            };
        }
        Err(e) => {
            return OfferAttempt::Failed(format!("Couldn't reach the chamber camera: {e}"));
        }
    };
    let status = response.status();
    if !(200..300).contains(&status) {
        return OfferAttempt::Failed(format!("The chamber camera answered HTTP {status}."));
    }
    let mut encoded = String::new();
    if let Err(e) = response
        .into_reader()
        .take((SDP_CAP * 2 + 1) as u64)
        .read_to_string(&mut encoded)
    {
        return OfferAttempt::Failed(format!("Couldn't read the chamber camera's answer: {e}"));
    }
    let invalid = || "The chamber camera didn't return a valid answer.".to_string();
    if encoded.len() > SDP_CAP * 2 {
        return OfferAttempt::Failed(invalid());
    }
    let compact: String = encoded
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let decoded = match STANDARD.decode(compact) {
        Ok(decoded) => decoded,
        Err(_) => {
            return if body_has_token_error(&encoded) {
                OfferAttempt::TokenRejected(format!("The chamber camera answered HTTP {status}."))
            } else {
                OfferAttempt::Failed(invalid())
            };
        }
    };
    let answer: Value = match serde_json::from_slice(&decoded) {
        Ok(answer) => answer,
        Err(_) => {
            let text = String::from_utf8_lossy(&decoded);
            return if body_has_token_error(&encoded) || body_has_token_error(&text) {
                OfferAttempt::TokenRejected(format!("The chamber camera answered HTTP {status}."))
            } else {
                OfferAttempt::Failed(invalid())
            };
        }
    };
    if answer.get("type").and_then(Value::as_str) != Some("answer") {
        let text = String::from_utf8_lossy(&decoded);
        return if body_has_token_error(&encoded) || body_has_token_error(&text) {
            OfferAttempt::TokenRejected(format!("The chamber camera answered HTTP {status}."))
        } else {
            OfferAttempt::Failed(invalid())
        };
    }
    match answer
        .get("sdp")
        .and_then(Value::as_str)
        .filter(|sdp| sdp.len() <= SDP_CAP && sdp.starts_with("v=0"))
    {
        Some(sdp) => OfferAttempt::Answer(sdp.to_string()),
        None => OfferAttempt::Failed(invalid()),
    }
}

/// Creality firmware may not resolve the mDNS names browsers put in ICE
/// candidates. Use this computer's address on the route to the printer.
fn numeric_camera_candidates(offer: &str, ip: IpAddr, port: u16) -> String {
    if !ip.is_ipv4() || !offer.contains(".local") {
        return offer.to_string();
    }
    // Connecting a UDP socket only selects a local route; it sends no packet.
    let local = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| {
            socket.connect((ip, port))?;
            socket.local_addr()
        })
        .ok()
        .map(|addr| addr.ip())
        .filter(|local| !local.is_unspecified());
    let Some(local) = local else {
        return offer.to_string();
    };
    offer
        .split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            let ending = &line[body.len()..];
            let Some(candidate) = body.strip_prefix("a=candidate:") else {
                return line.to_string();
            };
            let mut fields: Vec<String> = candidate.split(' ').map(str::to_string).collect();
            if fields.len() >= 8
                && fields[6] == "typ"
                && fields[7] == "host"
                && fields[4].ends_with(".local")
            {
                fields[4] = local.to_string();
                format!("a=candidate:{}{ending}", fields.join(" "))
            } else {
                line.to_string()
            }
        })
        .collect()
}

#[cfg(test)]
mod camera_tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn target(ip: &str) -> super::super::Target {
        super::super::Target {
            link: super::super::Link::Lan {
                ip: ip.parse().unwrap(),
                ports: super::super::Ports::default(),
            },
            key: None,
        }
    }

    fn serve(status: &str, body: String) -> (u16, std::thread::JoinHandle<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let status = status.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        len = value.trim().parse().unwrap();
                    }
                }
                headers.push_str(&line);
            }
            let mut request = vec![0; len];
            reader.read_exact(&mut request).unwrap();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nLocation: http://127.0.0.1:1/\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            (headers, String::from_utf8(request).unwrap())
        });
        (port, handle)
    }

    fn encoded(value: Value) -> String {
        STANDARD.encode(serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn camera_exchanges_base64_json_and_rewrites_mdns_candidates() {
        let answer = "v=0\r\ns=answer\r\n";
        let (port, server) = serve(
            "200 OK",
            encoded(serde_json::json!({"type": "answer", "sdp": answer})),
        );
        let offer = "v=0\r\na=candidate:1 1 udp 2122 browser.local 50000 typ host\r\na=candidate:2 1 udp 100 192.168.1.9 50001 typ host\r\n";
        assert_eq!(
            camera_offer_at(&target("127.0.0.1"), offer, port).unwrap(),
            answer
        );
        let (headers, body) = server.join().unwrap();
        assert!(headers.starts_with("POST /call/webrtc_local HTTP/1.1\r\n"));
        assert!(headers
            .to_ascii_lowercase()
            .contains("content-type: plain/text\r\n"));
        let decoded: Value = serde_json::from_slice(&STANDARD.decode(body).unwrap()).unwrap();
        assert_eq!(
            decoded,
            serde_json::json!({
                "type": "offer",
                "sdp": "v=0\r\na=candidate:1 1 udp 2122 127.0.0.1 50000 typ host\r\na=candidate:2 1 udp 100 192.168.1.9 50001 typ host\r\n"
            })
        );
    }

    #[test]
    fn camera_rejects_bad_answers_redirects_and_non_lan_printers() {
        for (status, body) in [
            ("200 OK", String::new()),
            ("200 OK", "not base64!".to_string()),
            (
                "200 OK",
                encoded(serde_json::json!({"type": "offer", "sdp": "v=0\r\n"})),
            ),
            (
                "200 OK",
                encoded(serde_json::json!({"type": "answer", "sdp": "invalid"})),
            ),
            ("302 Found", String::new()),
            ("503 Service Unavailable", String::new()),
        ] {
            let (port, server) = serve(status, body);
            assert!(camera_offer_at(&target("127.0.0.1"), "v=0\r\n", port).is_err());
            server.join().unwrap();
        }
        assert_eq!(
            camera_offer(&target("8.8.8.8"), "v=0\r\n").unwrap_err(),
            "Only printers on this network can be used."
        );
        let usb = super::super::Target {
            link: super::super::Link::Usb {
                path: "/dev/ttyUSB0".into(),
            },
            key: None,
        };
        assert_eq!(
            camera_offer(&usb, "v=0\r\n").unwrap_err(),
            "The chamber camera needs a network printer."
        );
        assert_eq!(
            camera_offer(&target("127.0.0.1"), "invalid").unwrap_err(),
            "The camera offer isn't valid."
        );
    }

    #[test]
    fn camera_no_token_needed_makes_no_token_request() {
        use super::super::fake::{CameraTokenMode, Fake};

        let answer = "v=0\r\ns=no-token-answer\r\n";
        let mut fake = Fake::new();
        fake.ports.stock = fake.stock(|_, _| true);
        let cam_port = fake.camera(CameraTokenMode::NotRequired, answer);

        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 1);
        assert_eq!(fake.count("token=none"), 1);
        assert_eq!(fake.count("get getToken"), 0);
        assert_eq!(fake.count("set "), 0);
    }

    #[test]
    fn camera_token_required_fetches_once_retries_once_and_caches() {
        use super::super::fake::{CameraTokenMode, Fake};

        let answer = "v=0\r\ns=token-answer\r\n";
        let mut fake = Fake::new();
        fake.state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!("secret-tok-1"));
        fake.ports.stock = fake.stock(|_, _| true);
        let cam_port = fake.camera(CameraTokenMode::RequireStateToken, answer);

        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake.count("token=none"), 1);
        assert_eq!(fake.count("token=present"), 1);
        assert_eq!(fake.count("get getToken"), 1);
        assert_eq!(fake.count("set "), 0);

        // Second call reuses cached token without hitting :9999 again.
        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 3);
        assert_eq!(fake.count("token=present"), 2);
        assert_eq!(fake.count("get getToken"), 1);
        assert_eq!(fake.count("set "), 0);
    }

    #[test]
    fn camera_stale_cached_token_refreshes_once_and_succeeds() {
        use super::super::fake::{CameraTokenMode, Fake};

        let answer = "v=0\r\ns=refreshed-answer\r\n";
        let mut fake = Fake::new();
        fake.state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!("secret-tok-1"));
        fake.ports.stock = fake.stock(|_, _| true);
        let cam_port = fake.camera(CameraTokenMode::RequireStateToken, answer);

        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake.count("get getToken"), 1);

        // Rotate token on the printer so the cached token is stale.
        fake.state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!("secret-tok-2"));

        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 4);
        assert_eq!(fake.count("get getToken"), 2);

        // Subsequent call uses the refreshed cached token immediately.
        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 5);
        assert_eq!(fake.count("get getToken"), 2);
        assert_eq!(fake.count("set "), 0);
    }

    #[test]
    fn camera_token_unavailable_preserves_http_status_error() {
        use super::super::fake::{CameraTokenMode, Fake};

        // Case A: stock :9999 port is closed.
        let fake_closed = Fake::new();
        let cam_closed = fake_closed.camera(CameraTokenMode::RequireStateToken, "v=0\r\n");
        let err_closed = camera_offer_at(&fake_closed.target(), "v=0\r\n", cam_closed).unwrap_err();
        assert!(err_closed.contains("400"), "unexpected error: {err_closed}");
        assert_eq!(fake_closed.count("POST /call/webrtc_local"), 1);

        // Case B: stock :9999 port answers without a token.
        let mut fake_null = Fake::new();
        fake_null.ports.stock = fake_null.stock(|_, _| true);
        let cam_null = fake_null.camera(CameraTokenMode::RequireStateToken, "v=0\r\n");
        let err_null = camera_offer_at(&fake_null.target(), "v=0\r\n", cam_null).unwrap_err();
        assert!(err_null.contains("400"), "unexpected error: {err_null}");
        assert_eq!(fake_null.count("POST /call/webrtc_local"), 1);
        assert_eq!(fake_null.count("get getToken"), 1);
        assert_eq!(fake_null.count("set "), 0);
    }

    #[test]
    fn camera_retry_fails_never_loops_and_never_leaks_token() {
        use super::super::fake::{CameraTokenMode, Fake};

        let secret = "ultra-secret-tok-99";
        let mut fake = Fake::new();
        fake.state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!(secret));
        fake.ports.stock = fake.stock(|_, _| true);
        let cam_port = fake.camera(CameraTokenMode::AlwaysReject, "v=0\r\n");

        let err = camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap_err();
        assert!(err.contains("400"), "unexpected error: {err}");
        assert!(!err.contains(secret));
        assert_eq!(fake.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake.count("get getToken"), 1);

        // Cached token that turns stale and refreshed token that still mismatches.
        let first_tok = "first-secret-tok-77";
        let wrong_tok = "still-wrong-tok-88";
        let mut fake_stale = Fake::new();
        fake_stale
            .state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!(first_tok));
        fake_stale.ports.stock = fake_stale.stock(|_, _| true);
        let cam_stale = fake_stale.camera(CameraTokenMode::RequireStateToken, "v=0\r\n");
        assert!(camera_offer_at(&fake_stale.target(), "v=0\r\n", cam_stale).is_ok());
        assert_eq!(fake_stale.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake_stale.count("get getToken"), 1);

        {
            let mut state = fake_stale.state.lock().unwrap();
            state.insert("cameraToken".into(), serde_json::json!("other-expected"));
            state.insert("token".into(), serde_json::json!(wrong_tok));
        }
        let err_stale = camera_offer_at(&fake_stale.target(), "v=0\r\n", cam_stale).unwrap_err();
        assert!(err_stale.contains("400"), "unexpected error: {err_stale}");
        assert!(!err_stale.contains(first_tok));
        assert!(!err_stale.contains(wrong_tok));
        assert_eq!(fake_stale.count("POST /call/webrtc_local"), 4);
        assert_eq!(fake_stale.count("get getToken"), 2);

        // Server echoing the token back in an HTTP 400 body must never leak it.
        let echoed = "echo-secret-tok-55";
        let mut fake_echo = Fake::new();
        fake_echo
            .state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!(echoed));
        fake_echo.ports.stock = fake_echo.stock(|_, _| true);
        let cam_echo = fake_echo.camera(CameraTokenMode::RejectEchoingToken, "v=0\r\n");
        let err_echo = camera_offer_at(&fake_echo.target(), "v=0\r\n", cam_echo).unwrap_err();
        assert!(err_echo.contains("400"), "unexpected error: {err_echo}");
        assert!(!err_echo.contains(echoed));
        assert_eq!(fake_echo.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake_echo.count("get getToken"), 1);

        // Debug representation of CameraToken must stay redacted.
        let tok = super::super::stock::CameraToken::new("secret-xyz").unwrap();
        assert!(!format!("{tok:?}").contains("secret-xyz"));
        assert_eq!(format!("{tok:?}"), "CameraToken([redacted])");
    }

    #[test]
    fn camera_non_400_with_token_error_body_retries_once_and_503_does_not() {
        use super::super::fake::{CameraTokenMode, Fake};

        let answer = "v=0\r\ns=recovered-401\r\n";
        let mut fake = Fake::new();
        fake.state
            .lock()
            .unwrap()
            .insert("token".into(), serde_json::json!("secret-401-tok"));
        fake.ports.stock = fake.stock(|_, _| true);
        let cam_port = fake.camera(CameraTokenMode::Non400TokenError, answer);

        assert_eq!(
            camera_offer_at(&fake.target(), "v=0\r\n", cam_port).unwrap(),
            answer
        );
        assert_eq!(fake.count("POST /call/webrtc_local"), 2);
        assert_eq!(fake.count("get getToken"), 1);

        // 503 without "token error" fails immediately with zero getToken calls.
        let (port_503, server_503) = serve("503 Service Unavailable", "busy".into());
        let mut fake_503 = Fake::new();
        fake_503.ports.stock = fake_503.stock(|_, _| true);
        let err_503 = camera_offer_at(&fake_503.target(), "v=0\r\n", port_503).unwrap_err();
        server_503.join().unwrap();
        assert!(err_503.contains("503"), "unexpected error: {err_503}");
        assert_eq!(fake_503.count("get getToken"), 0);
    }
}
