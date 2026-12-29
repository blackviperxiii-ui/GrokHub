use super::*;
use crate::openrouter_account::Connection;
use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
use nyx_agent::route::providers;
use nyx_agent::route::providers::{
    use_transport_for, use_vault_for, HttpReply, MemoryVault, ProviderTransport,
};
use std::path::PathBuf;
use std::sync::Arc;

const KEY: &str = "sk-abcdefghijklmnopqrstuv";

/// One sign-in at a time is the rule under test, so the tests take turns.
static TURN: Mutex<()> = Mutex::new(());

/// A config folder for one test, removed when the test ends.
struct Dir(PathBuf);

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// OpenRouter, faked: a key for `good-code`, else a 403, and a free account.
#[derive(Default)]
struct KeyWire(Mutex<Vec<String>>, Hook);

/// Run once, while OpenRouter is being asked about an account.
type Hook = Mutex<Option<Box<dyn Fn() + Send>>>;

impl ProviderTransport for KeyWire {
    fn get(&self, url: &str, _: &[(String, String)]) -> Result<HttpReply, String> {
        self.0.lock().unwrap().push(url.to_string());
        let meanwhile = self.1.lock().unwrap().take();
        if let Some(act) = meanwhile {
            act();
        }
        Ok(HttpReply {
            status: 200,
            body: r#"{"data":{"is_free_tier":true}}"#.into(),
            headers: Vec::new(),
        })
    }
    fn post(&self, url: &str, _: &[(String, String)], body: &str) -> Result<HttpReply, String> {
        self.0.lock().unwrap().push(url.to_string());
        let (status, body) = if body.contains(r#""code":"good-code""#) {
            (200, serde_json::json!({ "key": KEY }).to_string())
        } else {
            (403, "{}".to_string())
        };
        Ok(HttpReply {
            status,
            body,
            headers: Vec::new(),
        })
    }
}

fn dir(name: &str) -> (Dir, Arc<KeyWire>) {
    let (dir, wire) = dir_without_keychain(name);
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    (dir, wire)
}

fn dir_without_keychain(name: &str) -> (Dir, Arc<KeyWire>) {
    let root = std::env::temp_dir().join(format!(
        "grokhub-openrouter-sign-in-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("dir");
    use_key_store_for(&root, Arc::new(MemoryKeyStore::new()));
    let wire = Arc::new(KeyWire::default());
    use_transport_for(&root, wire.clone());
    (Dir(root), wire)
}

/// A query value from OpenRouter's page link.
fn param(link: &str, name: &str) -> String {
    let query = link.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .find_map(|p| p.strip_prefix(&format!("{name}=")))
        .unwrap_or("")
        .replace("%3A", ":")
        .replace("%2F", "/")
}

/// `localhost:<port>` on the address that is always there.
fn ipv4(host: &str) -> String {
    host.replace("localhost", "127.0.0.1")
}

/// The person approving on OpenRouter's page: their browser calls the
/// callback with `code` and the link's `state`.
fn approve_in_browser(link: &str, code: &'static str) {
    let callback = param(link, "callback_url");
    let state = param(link, "state");
    let (host, path) = callback
        .trim_start_matches("http://")
        .split_once('/')
        .map(|(h, p)| (h.to_string(), p.to_string()))
        .expect("callback");
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut sock = std::net::TcpStream::connect(ipv4(&host)).expect("callback port");
        let _ = write!(
            sock,
            "GET /{path}?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        );
        let mut sink = String::new();
        let _ = sock.read_to_string(&mut sink);
    });
}

/// A browser that opens and approves at once, recording what it opened.
fn approving(
    code: &'static str,
    opened: Arc<Mutex<Vec<String>>>,
) -> impl Fn(&str) -> Result<(), String> + Send + 'static {
    move |link: &str| {
        opened.lock().unwrap().push(link.to_string());
        approve_in_browser(link, code);
        Ok(())
    }
}

#[test]
fn only_openrouters_own_sign_in_page_opens() {
    for ok in [
        "https://openrouter.ai/auth?callback_url=x",
        "https://openrouter.ai/auth?a=1&b=2",
    ] {
        assert!(sign_in_page_ok(ok), "{ok}");
    }
    for bad in [
        "https://openrouter.ai/auth?",
        "https://openrouter.ai/auth",
        "https://openrouter.ai/settings/keys?x=1",
        "http://openrouter.ai/auth?x=1",
        "https://openrouter.ai.example.com/auth?x=1",
        "https://example.com/?https://openrouter.ai/auth?x=1",
        "https://openrouter.ai/auth?x=1 y",
        "",
    ] {
        assert!(!sign_in_page_ok(bad), "{bad}");
    }
}

#[test]
fn a_sign_in_saves_the_key_and_turns_openrouter_on_with_no_second_click() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("card");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let started = start(&config, approving("good-code", opened.clone()), false).expect("started");
    assert!(started.opened);
    assert_eq!(started.why, "");
    let page = "https://openrouter.ai/auth?callback_url=";
    assert!(started.url.starts_with(page), "{}", started.url);
    assert_eq!(*opened.lock().unwrap(), vec![started.url.clone()]);

    let v = wait().expect("saved");
    assert_eq!(
        *wire.0.lock().unwrap(),
        [
            "https://openrouter.ai/api/v1/auth/keys",
            "https://openrouter.ai/api/v1/key"
        ]
    );
    // No card: the key is saved and the page never carries it.
    assert!(!config.join("harness").join("park").exists());
    let wire_json = serde_json::to_string(&v).expect("json");
    assert!(!wire_json.contains(KEY), "{wire_json}");
    assert_eq!(v.status, "OpenRouter is connected.");
    assert!(providers::has_key(&config, "openrouter"));
    assert!(v.providers[0].ready);
    assert_eq!(v.openrouter.connection, Connection::Connected);
    assert!(v.openrouter.free_only);
    // The sign-in is over.
    assert_eq!(wait().unwrap_err(), NO_SIGN_IN);
}

#[test]
fn a_browser_that_does_not_open_still_signs_in_by_hand() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("by-hand");
    let started = start(
        &config,
        |link: &str| {
            // The page shows the link; the person opens it themselves.
            approve_in_browser(link, "good-code");
            Err("No browser opened".to_string())
        },
        false,
    )
    .expect("started");
    assert!(!started.opened);
    assert_eq!(started.why, "No browser opened");
    assert!(sign_in_page_ok(&started.url), "{}", started.url);

    let v = wait().expect("saved");
    assert_eq!(v.status, "OpenRouter is connected.");
    assert!(providers::has_key(&config, "openrouter"));
}

/// Wait for `done`, or fail after 20 s.
fn until(done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A browser that opens and records the link, and never calls back.
fn silent(opened: Arc<Mutex<Vec<String>>>) -> impl Fn(&str) -> Result<(), String> + Send + 'static {
    move |link: &str| {
        opened.lock().unwrap().push(link.to_string());
        Ok(())
    }
}

#[test]
fn a_second_start_picks_up_the_waiting_sign_in_and_an_unanswered_one_times_out() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("busy");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let first = start_within(
        &config,
        silent(opened.clone()),
        false,
        Duration::from_secs(3),
    )
    .expect("started");
    // A page that comes back gets the same link, and nothing new opens.
    let again = start(&config, approving("good-code", opened.clone()), false).expect("picked up");
    assert_eq!(again, first);
    assert_eq!(opened.lock().unwrap().len(), 1);

    assert_eq!(wait().unwrap_err(), "OpenRouter sign-in timed out");
    assert!(wire.0.lock().unwrap().is_empty());
    assert!(!config.join("harness").join("park").exists());
    assert_eq!(wait().unwrap_err(), NO_SIGN_IN);
}

#[test]
fn only_the_newest_wait_gets_the_result() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("newest");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let started = start(&config, silent(opened), false).expect("started");
    // The page that was left (or reloaded) is still waiting.
    let before = NEWEST_WAIT.load(Ordering::SeqCst);
    let left = std::thread::spawn(wait);
    until(|| NEWEST_WAIT.load(Ordering::SeqCst) == before + 1);
    // The page that came back picks the sign-in up and waits for it.
    let back = std::thread::spawn(wait);
    assert_eq!(left.join().unwrap().unwrap_err(), WAITED_ELSEWHERE);
    approve_in_browser(&started.url, "good-code");
    let v = back.join().unwrap().expect("saved");
    assert_eq!(v.status, "OpenRouter is connected.");
    assert!(providers::has_key(&config, "openrouter"));
    assert!(!config.join("harness").join("park").exists());
}

#[test]
fn a_stopped_sign_in_closes_its_port_and_saves_nothing() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("stop");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let started = start(&config, silent(opened.clone()), false).expect("started");
    let before = NEWEST_WAIT.load(Ordering::SeqCst);
    let waiting = std::thread::spawn(wait);
    until(|| NEWEST_WAIT.load(Ordering::SeqCst) == before + 1);
    stop();
    assert_eq!(waiting.join().unwrap().unwrap_err(), STOPPED);
    // The port is closed: a late callback finds nobody listening.
    let port = ipv4(&param(&started.url, "callback_url"))
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_string();
    assert!(std::net::TcpStream::connect(&port).is_err(), "{port}");
    assert!(wire.0.lock().unwrap().is_empty());
    assert!(!providers::has_key(&config, "openrouter"));
    // Stopping with nothing running is fine, and a new start opens a new page.
    stop();
    start(&config, approving("good-code", opened.clone()), false).expect("started again");
    assert_eq!(opened.lock().unwrap().len(), 2);
    wait().expect("saved");
    assert!(providers::has_key(&config, "openrouter"));
}

#[test]
fn a_key_nobody_waited_for_is_still_saved_and_the_next_start_opens_a_new_page() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("orphan");
    let opened = Arc::new(Mutex::new(Vec::new()));
    // The window closed mid sign-in: the key is saved, nobody waits.
    start(&config, approving("good-code", opened.clone()), false).expect("started");
    until(flow_ended);
    assert!(providers::has_key(&config, "openrouter"));
    start(&config, silent(opened.clone()), false).expect("started again");
    assert_eq!(opened.lock().unwrap().len(), 2);
    assert!(providers::has_key(&config, "openrouter"));
    assert!(!config.join("harness").join("park").exists());
    stop();
    assert_eq!(wait().unwrap_err(), STOPPED);
}

#[test]
fn a_code_openrouter_refuses_saves_nothing() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("refused");
    let opened = Arc::new(Mutex::new(Vec::new()));
    start(&config, approving("bad-code", opened), false).expect("started");
    assert_eq!(
        wait().unwrap_err(),
        "OpenRouter didn't hand over a key (HTTP 403)"
    );
    assert!(!config.join("harness").join("park").exists());
    assert!(!providers::has_key(&config, "openrouter"));
}

#[test]
fn offline_only_opens_no_page() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("offline");
    let _on = nyx_core::offline::force_for_thread(true);
    let opened = Arc::new(Mutex::new(Vec::new()));
    let err = start(&config, approving("good-code", opened.clone()), false).unwrap_err();
    assert_eq!(err, *nyx_core::offline::OFFLINE_MSG);
    assert!(opened.lock().unwrap().is_empty());
    assert!(wire.0.lock().unwrap().is_empty());
    assert_eq!(wait().unwrap_err(), NO_SIGN_IN);
}

#[test]
fn a_wait_with_no_sign_in_says_to_start_first() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(wait().unwrap_err(), "Start signing in first.");
}

#[test]
fn a_page_that_loads_picks_up_a_waiting_sign_in_and_not_an_ended_one() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("status");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let started = start(&config, silent(opened), false).expect("started");
    assert_eq!(
        status(),
        SignInStatus {
            waiting: Some(started.clone()),
            code: None,
        }
    );
    approve_in_browser(&started.url, "good-code");
    wait().expect("saved");
    // The key is saved, so a reloaded page finds the provider in its list.
    assert_eq!(
        status(),
        SignInStatus {
            waiting: None,
            code: None
        }
    );
    assert!(providers::has_key(&config, "openrouter"));
}

#[test]
fn a_stopped_sign_in_is_not_picked_up() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("status-stop");
    let opened = Arc::new(Mutex::new(Vec::new()));
    start(&config, silent(opened), false).expect("started");
    stop();
    assert_eq!(status().waiting, None);
    assert_eq!(wait().unwrap_err(), STOPPED);
}

#[test]
fn after_an_older_wait_took_the_result_the_next_wait_says_to_start_first() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("handed-again");
    let opened = Arc::new(Mutex::new(Vec::new()));
    start(&config, approving("good-code", opened), false).expect("started");
    // The reloaded page's old wait took the result for a page that is gone.
    wait().expect("saved");
    // The key is saved either way; the new page reads it from the list.
    assert_eq!(wait().unwrap_err(), NO_SIGN_IN);
    assert!(providers::has_key(&config, "openrouter"));
}

#[test]
fn a_pasted_code_connects_and_the_page_never_gets_the_verifier() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("code");
    let opened = Mutex::new(Vec::new());
    let started = start_code(&config, |link: &str| {
        opened.lock().unwrap().push(link.to_string());
        Ok(())
    })
    .expect("started");
    assert!(started.opened);
    assert_eq!(*opened.lock().unwrap(), vec![started.url.clone()]);
    assert_eq!(param(&started.url, "callback_url"), "");
    // A page that comes back is still asked for the code.
    assert_eq!(status().code, Some(started));
    assert_eq!(status().waiting, None);

    assert_eq!(
        finish_code(&config, "bad-code", false).unwrap_err(),
        "OpenRouter didn't hand over a key (HTTP 403)"
    );
    let v = finish_code(&config, " good-code ", false).expect("connected");
    assert_eq!(v.openrouter.connection, Connection::Connected);
    assert!(!serde_json::to_string(&v).unwrap().contains(KEY));
    assert_eq!(status().code, None);
    // The code is used: again trades nothing in.
    let asked = wire.0.lock().unwrap().len();
    assert_eq!(
        finish_code(&config, "good-code", false).unwrap_err(),
        NO_CODE
    );
    assert_eq!(wire.0.lock().unwrap().len(), asked);
}

#[test]
fn one_way_in_at_a_time() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("one-way");
    start(&config, silent(Arc::default()), false).expect("started");
    start_code(&config, |_: &str| Ok(())).expect("code");
    assert_eq!(status().waiting, None);
    assert_eq!(wait().unwrap_err(), STOPPED);
    start(&config, silent(Arc::default()), false).expect("started again");
    assert_eq!(status().code, None);
    // Cancel ends either.
    stop();
    assert_eq!(wait().unwrap_err(), STOPPED);
    start_code(&config, |_: &str| Ok(())).expect("code");
    stop();
    assert_eq!(
        finish_code(&config, "good-code", false).unwrap_err(),
        NO_CODE
    );
}

#[test]
fn disconnecting_stops_a_sign_in_that_waits() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, _wire) = dir("disconnect");
    start(&config, approving("good-code", Arc::default()), false).expect("started");
    wait().expect("connected");
    // Reconnecting, and then Disconnect instead.
    start(&config, silent(Arc::default()), false).expect("started again");
    let v = crate::openrouter_account::disconnect(&config).expect("disconnected");
    assert_eq!(wait().unwrap_err(), STOPPED);
    assert_eq!(v.openrouter.connection, Connection::Disconnected);
    assert!(v.providers.is_empty());
    assert!(!providers::has_key(&config, "openrouter"));
}

#[test]
fn with_no_keychain_no_page_opens() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    // No vault set for this folder, and tests have no system one.
    let (config, wire) = dir_without_keychain("no-keychain");
    let opened = Arc::new(Mutex::new(Vec::new()));
    let err = start(&config, approving("good-code", opened.clone()), false).unwrap_err();
    assert_eq!(err, openrouter::KEYCHAIN_OFF);
    assert_eq!(start_code(&config, |_: &str| Ok(())).unwrap_err(), err);
    assert!(opened.lock().unwrap().is_empty());
    assert!(wire.0.lock().unwrap().is_empty());
}

#[test]
fn cancelling_a_pasted_code_or_key_on_its_way_saves_nothing() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("cancel-paste");
    start_code(&config, |_: &str| Ok(())).expect("code");
    *wire.1.lock().unwrap() = Some(Box::new(stop));
    assert_eq!(
        finish_code(&config, "good-code", false).unwrap_err(),
        STOPPED
    );
    assert_eq!(status().code, None);
    *wire.1.lock().unwrap() = Some(Box::new(stop));
    assert_eq!(paste_key(&config, KEY, false).unwrap_err(), STOPPED);
    assert!(!providers::has_key(&config, "openrouter"));
    // Left alone, the same key connects.
    let v = paste_key(&config, KEY, false).expect("connected");
    assert_eq!(v.openrouter.connection, Connection::Connected);
}

#[test]
fn disconnecting_while_a_key_is_on_its_way_stays_disconnected() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("disconnect-paste");
    let at = config.to_path_buf();
    *wire.1.lock().unwrap() = Some(Box::new(move || {
        crate::openrouter_account::disconnect(&at).expect("disconnected");
    }));
    assert_eq!(paste_key(&config, KEY, false).unwrap_err(), STOPPED);
    assert!(!providers::has_key(&config, "openrouter"));
}

#[test]
fn a_new_sign_in_doesnt_wait_for_a_stopped_one_still_in_a_request() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (config, wire) = dir("stalled");
    let (go, held) = mpsc::channel::<()>();
    *wire.1.lock().unwrap() = Some(Box::new(move || {
        let _ = held.recv_timeout(Duration::from_secs(20));
    }));
    start(&config, approving("good-code", Arc::default()), false).expect("started");
    until(|| wire.0.lock().unwrap().len() == 2);
    stop();
    start(&config, silent(Arc::default()), false).expect("started again at once");
    go.send(()).unwrap();
    stop();
    assert_eq!(wait().unwrap_err(), STOPPED);
    assert!(!providers::has_key(&config, "openrouter"));
}
