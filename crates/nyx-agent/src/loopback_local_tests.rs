use super::*;
use std::cell::Cell;
use std::io::Read;
use std::net::SocketAddr;

const LONG: Duration = Duration::from_secs(600);

fn never() -> bool {
    false
}

fn send(at: SocketAddr, line: &str) -> String {
    let mut sock = TcpStream::connect(at).unwrap();
    write!(sock, "{line} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut reply = String::new();
    let _ = sock.read_to_string(&mut reply);
    reply
}

/// Send `lines` to `callback` one after another while it waits for `s1`: how
/// the wait ended and every reply.
fn drive(
    callback: LocalCallback,
    at: SocketAddr,
    lines: &'static [&'static str],
) -> (Result<String, NoCode>, Vec<String>) {
    let browser = std::thread::spawn(move || lines.iter().map(|l| send(at, l)).collect::<Vec<_>>());
    let started = std::time::Instant::now();
    let ended = callback
        .wait("s1", Duration::from_secs(20), &|| started.elapsed(), &never)
        .map(|code| code.to_string());
    drop(callback);
    (ended, browser.join().unwrap())
}

#[test]
fn the_redirect_is_localhost_and_only_loopback_addresses_listen_on_its_port() {
    let callback = LocalCallback::bind().unwrap();
    assert_eq!(
        callback.redirect(),
        format!("http://localhost:{}/callback", callback.port)
    );
    let at: Vec<SocketAddr> = callback
        .listeners
        .iter()
        .map(|l| l.local_addr().unwrap())
        .collect();
    assert_eq!(at[0], (Ipv4Addr::LOCALHOST, callback.port).into());
    if let Some(v6) = at.get(1) {
        assert_eq!(*v6, (Ipv6Addr::LOCALHOST, callback.port).into());
    }
    assert!(at.len() <= 2 && at.iter().all(|a| a.ip().is_loopback()));
}

#[test]
fn a_code_comes_back_over_ipv4_and_over_ipv6() {
    let v4 = LocalCallback::bind().unwrap();
    let at = (Ipv4Addr::LOCALHOST, v4.port).into();
    let (code, _) = drive(v4, at, &["GET /callback?code=four&state=s1"]);
    assert_eq!(code.as_deref(), Ok("four"));

    let v6 = LocalCallback::bind().unwrap();
    // A computer with no IPv6 has nothing to try here.
    if v6.listeners.len() == 2 {
        let at = (Ipv6Addr::LOCALHOST, v6.port).into();
        let (code, _) = drive(v6, at, &["GET /callback?code=six&state=s1"]);
        assert_eq!(code.as_deref(), Ok("six"));
    }
}

#[test]
fn strays_and_a_wrong_state_leave_the_sign_in_waiting_for_its_own_answer() {
    let callback = LocalCallback::bind().unwrap();
    let at = (Ipv4Addr::LOCALHOST, callback.port).into();
    let (code, replies) = drive(
        callback,
        at,
        &[
            "GET /favicon.ico",
            "POST /callback?code=p&state=s1",
            "GET /callback?code=none",
            "GET /callback?code=wrong&state=s2",
            "GET /callback?code=twice&state=s1&state=s2",
            "GET /callback?error=access_denied&state=s2",
            "GET /callback?code=right&state=s1",
        ],
    );
    assert_eq!(code.as_deref(), Ok("right"));
    let status: Vec<&str> = replies
        .iter()
        .map(|r| r.split(' ').nth(1).unwrap())
        .collect();
    assert_eq!(status, ["404", "404", "400", "400", "400", "400", "200"]);
}

#[test]
fn a_denial_ends_the_wait_with_or_without_its_state() {
    for line in [
        &["GET /callback?error=access_denied&state=s1"],
        // OpenRouter sends no state when the person says no.
        &["GET /callback?error=access_denied"],
    ] {
        let callback = LocalCallback::bind().unwrap();
        let at = (Ipv4Addr::LOCALHOST, callback.port).into();
        let (ended, replies) = drive(callback, at, line);
        assert_eq!(ended, Err(NoCode::Denied));
        assert!(replies[0].contains("<h1>Connection cancelled</h1>"));
    }
}

#[test]
fn the_page_repeats_nothing_from_the_request_and_loads_nothing() {
    let callback = LocalCallback::bind().unwrap();
    let at = (Ipv4Addr::LOCALHOST, callback.port).into();
    let (_, replies) = drive(
        callback,
        at,
        &[
            "GET /callback?code=%3Cscript%3Eecho-me&state=wrong-state",
            "GET /callback?code=secret-code&state=s1&note=echo-me",
        ],
    );
    assert!(replies[1].contains("<h1>Back to Nyx Agent</h1>"));
    for reply in &replies {
        for never in [
            "echo-me",
            "secret-code",
            "wrong-state",
            "s1&",
            "<script",
            "http://",
            "https://",
            "src=",
            "url(",
        ] {
            assert!(!reply.contains(never), "{never} is in {reply}");
        }
        assert!(reply.contains("Content-Security-Policy: default-src 'none';"));
        assert!(reply.contains("Cache-Control: no-store"));
    }
}

#[test]
fn the_wait_ends_at_ten_minutes_on_the_clock_and_not_before() {
    let callback = LocalCallback::bind().unwrap();
    // Each look at the clock is one minute later: 1, 2, ... 10.
    let minutes = Cell::new(0);
    let ended = callback.wait(
        "s1",
        LONG,
        &|| {
            minutes.set(minutes.get() + 1);
            Duration::from_secs(minutes.get() * 60)
        },
        &never,
    );
    assert_eq!(ended, Err(NoCode::TimedOut));
    assert_eq!(minutes.get(), 10);

    // One second short of ten minutes still takes the code.
    let at = (Ipv4Addr::LOCALHOST, callback.port).into();
    let browser = std::thread::spawn(move || send(at, "GET /callback?code=late&state=s1"));
    let code = callback.wait("s1", LONG, &|| Duration::from_secs(599), &never);
    assert_eq!(code.unwrap().as_str(), "late");
    drop(callback);
    browser.join().unwrap();
}

#[test]
fn a_stopped_wait_ends_and_dropping_it_closes_the_port() {
    let callback = LocalCallback::bind().unwrap();
    let ended = callback.wait("s1", LONG, &|| Duration::ZERO, &|| true);
    assert_eq!(ended, Err(NoCode::Stopped));
    let at: SocketAddr = (Ipv4Addr::LOCALHOST, callback.port).into();
    drop(callback);
    assert!(TcpStream::connect(at).is_err());
}

#[test]
fn mcp_and_chatgpt_sign_ins_keep_their_127_0_0_1_redirect() {
    let (_mcp, redirect) = crate::loopback::bind().unwrap();
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
    let (_plan, redirect) = crate::loopback::bind_path("/auth/callback").unwrap();
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/auth/callback"));
}

#[test]
fn a_connection_that_trickles_bytes_doesnt_hold_up_the_real_callback() {
    let callback = LocalCallback::bind().unwrap();
    let at: SocketAddr = (Ipv4Addr::LOCALHOST, callback.port).into();
    let mut slow = TcpStream::connect(at).unwrap();
    std::thread::spawn(move || {
        // Never a line end, and never silent for as long as one read may wait.
        while slow.write_all(b"x").is_ok() {
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let started = std::time::Instant::now();
    let (code, _) = drive(callback, at, &["GET /callback?code=real&state=s1"]);
    assert_eq!(code.as_deref(), Ok("real"));
    assert!(started.elapsed() < Duration::from_secs(10));
}
