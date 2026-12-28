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

/// Exchange a receive-only WebRTC offer with a saved printer's camera.
pub fn camera_offer(target: &super::Target, offer: &str) -> Result<String, String> {
    camera_offer_at(target, offer, CAMERA_PORT)
}

fn camera_offer_at(target: &super::Target, offer: &str, port: u16) -> Result<String, String> {
    let super::Link::Lan { ip, .. } = &target.link else {
        return Err("The chamber camera needs a network printer.".into());
    };
    if !crate::print_alerts::is_lan_ip(ip) {
        return Err("Only printers on this network can be used.".into());
    }
    if offer.len() > SDP_CAP || !offer.starts_with("v=0") {
        return Err("The camera offer isn't valid.".into());
    }
    let offer = numeric_camera_candidates(offer, *ip, port);
    let body = serde_json::to_vec(&serde_json::json!({"type": "offer", "sdp": offer}))
        .map_err(|e| e.to_string())?;
    let response = agent(READ)
        .post(&url(*ip, port, "/call/webrtc_local"))
        // Creality's camera service expects this literal content type.
        .header("Content-Type", "plain/text")
        .send_string(&STANDARD.encode(body))
        .map_err(|e| format!("Couldn't reach the chamber camera: {e}"))?;
    if !(200..300).contains(&response.status()) {
        return Err(format!(
            "The chamber camera answered HTTP {}.",
            response.status()
        ));
    }
    let mut encoded = String::new();
    response
        .into_reader()
        .take((SDP_CAP * 2 + 1) as u64)
        .read_to_string(&mut encoded)
        .map_err(|e| format!("Couldn't read the chamber camera's answer: {e}"))?;
    let invalid = || "The chamber camera didn't return a valid answer.".to_string();
    if encoded.len() > SDP_CAP * 2 {
        return Err(invalid());
    }
    let compact: String = encoded
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let decoded = STANDARD.decode(compact).map_err(|_| invalid())?;
    let answer: Value = serde_json::from_slice(&decoded).map_err(|_| invalid())?;
    if answer.get("type").and_then(Value::as_str) != Some("answer") {
        return Err(invalid());
    }
    answer
        .get("sdp")
        .and_then(Value::as_str)
        .filter(|sdp| sdp.len() <= SDP_CAP && sdp.starts_with("v=0"))
        .map(str::to_string)
        .ok_or_else(invalid)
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
}
