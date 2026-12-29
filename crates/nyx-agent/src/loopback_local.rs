//! The `http://localhost:<port>/callback` redirect, opt-in for sign-ins whose
//! provider asks for that name (OpenRouter). MCP servers and ChatGPT keep
//! [`crate::loopback`]'s `127.0.0.1` one.
//!
//! A browser may resolve `localhost` to IPv4 or IPv6, so both loopback
//! addresses listen on one port. Nothing listens beyond this computer.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use nyx_core::pkce::Callback;
use zeroize::Zeroizing;

const PATH: &str = "/callback";
/// Ports tried when something else has the same port on `[::1]`.
const PORT_TRIES: usize = 16;
/// How long a connection may take, in all, to say what it wants. A browser
/// opens spare ones that stay silent, and neither they nor one that trickles
/// bytes may hold up the real callback.
const READ_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(40);

/// Why a wait ended with no code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoCode {
    /// The person said no on the provider's page, or it ended the sign-in.
    Denied,
    /// `stop` said so.
    Stopped,
    TimedOut,
    Failed(String),
}

/// The port one sign-in listens on, closed when dropped.
pub(crate) struct LocalCallback {
    listeners: Vec<TcpListener>,
    port: u16,
}

impl LocalCallback {
    /// Take a free port the OS picks, on `127.0.0.1` and, where this computer
    /// has IPv6, on `[::1]` too.
    pub(crate) fn bind() -> Result<Self, String> {
        for _ in 0..PORT_TRIES {
            let v4 = listen((Ipv4Addr::LOCALHOST, 0).into()).map_err(|e| e.to_string())?;
            let port = v4.local_addr().map_err(|e| e.to_string())?.port();
            match listen((Ipv6Addr::LOCALHOST, port).into()) {
                Ok(v6) => {
                    return Ok(Self {
                        listeners: vec![v4, v6],
                        port,
                    })
                }
                // Another program has this port on `[::1]` and would be
                // handed the code, so this port is no good.
                Err(e) if e.kind() == ErrorKind::AddrInUse => continue,
                // No IPv6 here: the browser can only come to `127.0.0.1`.
                Err(_) => {
                    return Ok(Self {
                        listeners: vec![v4],
                        port,
                    })
                }
            }
        }
        Err("No free port for the sign-in. Try again.".into())
    }

    pub(crate) fn redirect(&self) -> String {
        format!("http://localhost:{}{PATH}", self.port)
    }

    /// Wait for this sign-in's code, until `elapsed` reaches `wait`. Strays
    /// get a 404 and a callback with the wrong `state` a page that says so;
    /// neither ends the wait.
    pub(crate) fn wait(
        &self,
        state: &str,
        wait: Duration,
        elapsed: &dyn Fn() -> Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Zeroizing<String>, NoCode> {
        loop {
            if stop() {
                return Err(NoCode::Stopped);
            }
            if elapsed() >= wait {
                return Err(NoCode::TimedOut);
            }
            let mut idle = true;
            for listener in &self.listeners {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    // A browser that hung up first is not this port failing.
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock
                                | ErrorKind::Interrupted
                                | ErrorKind::ConnectionAborted
                                | ErrorKind::ConnectionReset
                        ) =>
                    {
                        continue
                    }
                    Err(e) => return Err(NoCode::Failed(e.to_string())),
                };
                idle = false;
                if let Some(ended) = answer(&mut stream, state) {
                    return ended;
                }
            }
            if idle {
                std::thread::sleep(POLL);
            }
        }
    }
}

fn listen(at: std::net::SocketAddr) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(at)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// A connection read until `until` and no longer.
struct Until<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// Read one request and answer it. `None`: the wait goes on.
fn answer(stream: &mut TcpStream, state: &str) -> Option<Result<Zeroizing<String>, NoCode>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(READ_WAIT));
    let head = Zeroizing::new(crate::loopback::request_line(&mut Until {
        stream,
        until: Instant::now() + READ_WAIT,
    }));
    let (reply, ended) = match nyx_core::pkce::read_callback(&head, state, PATH) {
        Callback::Stray => (
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
            None,
        ),
        Callback::NotThisSignIn => (
            page(
                "400 Bad Request",
                "This isn't the sign-in that's waiting",
                "Nothing was connected. Go back to Nyx Agent and use the sign-in page it opened.",
            ),
            None,
        ),
        Callback::Denied => (
            page(
                "200 OK",
                "Connection cancelled",
                "Nothing was connected. You can close this tab and go back to Nyx Agent.",
            ),
            Some(Err(NoCode::Denied)),
        ),
        Callback::Code(code) => (
            page(
                "200 OK",
                "Back to Nyx Agent",
                "OpenRouter signed you in. Nyx Agent is finishing up, so you can close this tab.",
            ),
            Some(Ok(Zeroizing::new(code))),
        ),
    };
    let _ = stream.write_all(reply.as_bytes());
    ended
}

/// A whole page in one reply: no script, no outside file, and nothing from
/// the request in it.
fn page(status: &str, title: &str, text: &str) -> String {
    let body = format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title>
<link rel="icon" href="data:,">
<style>
:root{{color-scheme:light dark;--bg:#f6f6f4;--card:#fff;--text:#1c1c1a;--muted:#5c5c58;--line:#dcdcd6;--red:#d7263d}}
@media (prefers-color-scheme:dark){{:root{{--bg:#0b0b0d;--card:#151518;--text:#f2f2ef;--muted:#a9a9a4;--line:#2b2b30}}}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;padding:24px;background:var(--bg);color:var(--text);font:16px/1.5 system-ui,sans-serif}}
main{{width:min(100%,460px);padding:32px;background:var(--card);border:1px solid var(--line);border-top:3px solid var(--red);border-radius:16px}}
h1{{margin:0 0 8px;font-size:22px;line-height:1.25}}
p{{margin:0;color:var(--muted)}}
</style>
</head>
<body><main><h1>{title}</h1><p>{text}</p></main></body>
</html>
"##
    );
    format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

#[cfg(test)]
#[path = "loopback_local_tests.rs"]
mod tests;
