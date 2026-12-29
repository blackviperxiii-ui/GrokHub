use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

use nyx_core::model_registry::free_budget::{self, FreeBudget, FreeStop};
use nyx_core::model_registry::quota::{OpenRouterState, QuotaLedger};
use nyx_core::model_registry::store::{load_quota, save_quota, save_registry};

use crate::harness::test_dir;
use crate::route::live::{self, RouteCall};
use crate::route::quota::{check_openrouter, standing};

const OLD: &str = "sk-old-abcdefghijklmnopqrstuv";
const NEW: &str = "sk-new-abcdefghijklmnopqrstuv";
const CODE: &str = "one-time-code-abcdef";
/// 2026-11-07 12:00 UTC.
const NOON: u64 = 1_794_052_800_000;
const FREE: &str = "openrouter/nvidia/nemotron-3.5-super-vl:free";
const PAID: &str = "openrouter/vendor/reasoner";

fn never() -> bool {
    false
}

/// OpenRouter, faked: `/auth/keys` sells `sells`, `/key` and chats answer with
/// what the test sets.
struct Wire {
    sells: &'static str,
    account: Mutex<Result<HttpReply, String>>,
    chat: Mutex<HttpReply>,
    sent: Mutex<Vec<(String, String)>>,
}

fn reply(status: u16, body: &str) -> HttpReply {
    HttpReply {
        status,
        body: body.into(),
        headers: Vec::new(),
    }
}

fn free_account() -> HttpReply {
    reply(
        200,
        r#"{"data":{"is_free_tier":true,"limit":null,"limit_remaining":null,"free_model_daily_requests":{"used":3,"limit":50,"remaining":47}}}"#,
    )
}

fn paid_account() -> HttpReply {
    reply(
        200,
        r#"{"data":{"is_free_tier":false,"limit":null,"limit_remaining":null,"free_model_daily_requests":{"used":0,"limit":1000,"remaining":1000}}}"#,
    )
}

impl Wire {
    fn account(&self, r: Result<HttpReply, String>) {
        *self.account.lock().unwrap() = r;
    }
    fn urls(&self) -> Vec<String> {
        let sent = self.sent.lock().unwrap();
        sent.iter().map(|(url, _)| url.clone()).collect()
    }
}

impl ProviderTransport for Wire {
    fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpReply, String> {
        let auth = headers.iter().find(|(k, _)| k == "Authorization");
        self.sent
            .lock()
            .unwrap()
            .push((format!("GET {url}"), auth.unwrap().1.clone()));
        self.account.lock().unwrap().clone()
    }
    fn post(&self, url: &str, _: &[(String, String)], body: &str) -> Result<HttpReply, String> {
        self.sent
            .lock()
            .unwrap()
            .push((format!("POST {url}"), body.into()));
        if url.ends_with("/auth/keys") {
            return Ok(if body.contains(&format!(r#""code":"{CODE}""#)) {
                reply(200, &json!({ "key": self.sells }).to_string())
            } else {
                reply(403, "{}")
            });
        }
        Ok(self.chat.lock().unwrap().clone())
    }
}

/// A keyring that can be switched off.
#[derive(Default)]
struct Keyring {
    keys: MemoryVault,
    no_read: AtomicBool,
    no_write: AtomicBool,
}

impl KeyVault for Keyring {
    fn get(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        if self.no_read.load(Ordering::SeqCst) {
            return Err("locked".into());
        }
        self.keys.get(id)
    }
    fn set(&self, id: &str, key: &str) -> Result<(), String> {
        if self.no_write.load(Ordering::SeqCst) {
            return Err("locked".into());
        }
        self.keys.set(id, key)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        if self.no_write.load(Ordering::SeqCst) {
            return Err("locked".into());
        }
        self.keys.delete(id)
    }
}

fn setup(label: &str) -> (PathBuf, Arc<Wire>, Arc<Keyring>) {
    let dir = test_dir(&format!("openrouter-{label}"));
    let keyring = Arc::new(Keyring::default());
    use_vault_for(&dir, keyring.clone());
    let wire = Arc::new(Wire {
        sells: NEW,
        account: Mutex::new(Ok(free_account())),
        chat: Mutex::new(reply(500, "{}")),
        sent: Mutex::new(Vec::new()),
    });
    use_transport_for(&dir, wire.clone());
    (dir, wire, keyring)
}

fn sign_in(dir: &Path, key: &str) -> Result<(), String> {
    connect(dir, key, KeyFrom::SignIn, false, &never, NOON)
}

fn saved(dir: &Path) -> Option<String> {
    read_key(dir, ID).unwrap().map(|k| k.to_string())
}

fn grants(dir: &Path) -> usize {
    ConsentLedger::load_now(dir)
        .active()
        .filter(|g| g.destination == "openrouter.ai")
        .count()
}

fn names(url: &str) -> Vec<&str> {
    let (page, query) = url.split_once('?').unwrap();
    assert_eq!(page, "https://openrouter.ai/auth");
    query
        .split('&')
        .map(|p| p.split_once('=').unwrap().0)
        .collect()
}

/// Every file under `dir`, as text.
fn files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                found.push((path, text));
            }
        }
    }
    found
}

fn assert_nowhere(dir: &Path, secrets: &[&str]) {
    let found = files(dir);
    assert!(!found.is_empty());
    for (path, text) in found {
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} is in {}", path.display());
        }
    }
}

#[test]
fn the_sign_in_page_gets_a_localhost_callback_and_no_limit_expiry_or_workspace() {
    let url = auth_url(Some(("http://localhost:51423/callback", "st")), "ch");
    assert_eq!(
        url,
        "https://openrouter.ai/auth?callback_url=http%3A%2F%2Flocalhost%3A51423%2Fcallback&code_challenge=ch&code_challenge_method=S256&state=st&key_label=Nyx%20Agent"
    );
    // The code page is asked for by leaving the callback out.
    assert_eq!(
        names(&CodeSignIn::start().url),
        ["code_challenge", "code_challenge_method", "key_label"]
    );
}

#[test]
fn every_sign_in_makes_its_own_verifier() {
    let (a, b) = (CodeSignIn::start(), CodeSignIn::start());
    assert_ne!(*a.verifier, *b.verifier);
    assert!(a.verifier.len() >= 43);
    assert!(a.url.contains(&nyx_core::pkce::pkce_challenge(&a.verifier)));
    assert!(!a.url.contains(a.verifier.as_str()));
}

#[test]
fn the_browser_has_ten_minutes() {
    assert_eq!(SIGN_IN_WAIT, Duration::from_secs(10 * 60));
}

#[test]
fn a_callback_that_comes_twice_buys_one_key() {
    let (dir, wire, _) = setup("twice");
    let browsers = Mutex::new(Vec::new());
    let open = |link: &str| {
        let get = |name: &str| {
            let query = link.split_once('?').unwrap().1;
            let start = format!("{name}=");
            let found = query.split('&').find_map(|p| p.strip_prefix(&start));
            found.unwrap().replace("%3A", ":").replace("%2F", "/")
        };
        let port: u16 = get("callback_url")
            .trim_start_matches("http://localhost:")
            .trim_end_matches("/callback")
            .parse()
            .unwrap();
        let state = get("state");
        for _ in 0..2 {
            // Both are connected before the wait reads either.
            let mut sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            use std::io::Write;
            write!(
                sock,
                "GET /callback?code={CODE}&state={state} HTTP/1.1\r\n\r\n"
            )
            .unwrap();
            browsers.lock().unwrap().push(sock);
        }
        Ok(())
    };
    let key = browser_key(&dir, &open, Duration::from_secs(20), &never).unwrap();
    assert_eq!(key.as_str(), NEW);
    assert_eq!(wire.urls(), ["POST https://openrouter.ai/api/v1/auth/keys"]);
}

#[test]
fn saying_no_in_the_browser_reads_as_cancelled_and_buys_nothing() {
    let (dir, wire, _) = setup("denied");
    let open = |link: &str| {
        let port = link
            .split_once("localhost%3A")
            .and_then(|(_, rest)| rest.split_once('%'))
            .unwrap()
            .0
            .parse::<u16>()
            .unwrap();
        std::thread::spawn(move || {
            use std::io::Write;
            let mut sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = write!(
                sock,
                "GET /callback?error=access_denied&error_description=echo HTTP/1.1\r\n\r\n"
            );
            let _ = sock.read_to_string(&mut String::new());
        });
        Ok(())
    };
    let err = browser_key(&dir, &open, Duration::from_secs(20), &never).unwrap_err();
    assert_eq!(err, "Connection cancelled");
    assert!(wire.urls().is_empty());
}

#[test]
fn connecting_checks_the_key_turns_openrouter_on_and_picks_free_models() {
    let (dir, wire, _) = setup("connect");
    assert_eq!(link(&dir), Link::Off);
    sign_in(&dir, NEW).unwrap();
    // One account read with the new key, and no test question to a model.
    assert_eq!(
        *wire.sent.lock().unwrap(),
        [(
            "GET https://openrouter.ai/api/v1/key".to_string(),
            format!("Bearer {NEW}")
        )]
    );
    assert_eq!(link(&dir), Link::On);
    assert_eq!(usable(&dir, CALL_DATA), ["openrouter"]);
    let now = standing(&dir, NOON).openrouter;
    assert_eq!(now.state, OpenRouterState::FreeOnly);
    assert_eq!(
        (now.free_daily_remaining, now.free_daily_limit),
        (Some(47), Some(50))
    );
    assert!(now.free_only);
}

#[test]
fn with_another_ai_answering_a_connection_leaves_paid_models_in() {
    let (dir, _, _) = setup("other-ai");
    connect(&dir, NEW, KeyFrom::SignIn, true, &never, NOON).unwrap();
    assert!(!standing(&dir, NOON).openrouter.free_only);
}

#[test]
fn reconnecting_swaps_the_key_and_keeps_the_pick_and_one_grant() {
    let (dir, _, _) = setup("reconnect");
    sign_in(&dir, OLD).unwrap();
    select(&dir, Selection::Auto).unwrap();
    sign_in(&dir, NEW).unwrap();
    assert_eq!(saved(&dir).as_deref(), Some(NEW));
    assert!(!standing(&dir, NOON).openrouter.free_only);
    assert_eq!(grants(&dir), 1);
}

#[test]
fn a_reconnect_that_fails_keeps_the_key_that_worked() {
    let (dir, wire, keyring) = setup("keep-old");
    sign_in(&dir, OLD).unwrap();
    let before = load_quota(&dir);

    wire.account(Ok(reply(401, "{}")));
    assert_eq!(sign_in(&dir, NEW).unwrap_err(), KEY_REFUSED);

    // A pasted key OpenRouter couldn't check.
    let paste = || connect(&dir, NEW, KeyFrom::Pasted, false, &never, NOON);
    for answer in [
        Err("no route to host".to_string()),
        Ok(reply(503, "")),
        Ok(reply(200, "<html>a captive portal</html>")),
    ] {
        wire.account(answer);
        assert_eq!(paste().unwrap_err(), NOT_CHECKED);
    }
    wire.account(Ok(free_account()));
    let err = connect(&dir, "too short", KeyFrom::Pasted, false, &never, NOON).unwrap_err();
    assert_eq!(err, "Paste the whole key.");

    // Stopped while OpenRouter was being asked.
    let err = connect(&dir, NEW, KeyFrom::SignIn, false, &|| true, NOON).unwrap_err();
    assert_eq!(err, STOPPED);

    keyring.no_write.store(true, Ordering::SeqCst);
    assert_eq!(sign_in(&dir, NEW).unwrap_err(), KEYCHAIN_OFF);

    assert_eq!(saved(&dir).as_deref(), Some(OLD));
    assert_eq!(link(&dir), Link::On);
    assert_eq!(load_quota(&dir), before);
}

#[test]
fn a_busy_or_silent_openrouter_doesnt_cost_the_key_it_just_made() {
    let (dir, wire, _) = setup("busy");
    let mut busy = reply(429, "{}");
    busy.headers = vec![("Retry-After".into(), "30".into())];
    wire.account(Ok(busy));
    sign_in(&dir, NEW).unwrap();
    assert_eq!(saved(&dir).as_deref(), Some(NEW));
    assert_eq!(link(&dir), Link::On);
    let now = standing(&dir, NOON).openrouter;
    assert_eq!(now.limited_until_ms, NOON + 30_000);
    assert!(now.permits(true));

    let (dir, wire, _) = setup("silent");
    wire.account(Err("timed out".into()));
    sign_in(&dir, NEW).unwrap();
    assert_eq!(link(&dir), Link::On);
}

#[test]
fn with_no_keychain_nothing_is_saved_anywhere() {
    let (dir, wire, keyring) = setup("no-keychain");
    // Read and write both off: said before anything is sent.
    keyring.no_read.store(true, Ordering::SeqCst);
    keyring.no_write.store(true, Ordering::SeqCst);
    assert_eq!(ready_to_connect(&dir).unwrap_err(), KEYCHAIN_OFF);
    assert_eq!(sign_in(&dir, NEW).unwrap_err(), KEYCHAIN_OFF);
    assert!(wire.urls().is_empty());
    // It opens for reading and then won't take the key.
    keyring.no_read.store(false, Ordering::SeqCst);
    assert_eq!(sign_in(&dir, NEW).unwrap_err(), KEYCHAIN_OFF);
    assert_eq!(link(&dir), Link::Off);
    assert_eq!(grants(&dir), 0);
    assert_nowhere(&dir, &[NEW]);
    // Try again, once the keychain is back.
    keyring.no_write.store(false, Ordering::SeqCst);
    sign_in(&dir, NEW).unwrap();
    assert_eq!(link(&dir), Link::On);
    // Locked later: said as such, not as a missing key.
    keyring.no_read.store(true, Ordering::SeqCst);
    forget_key_cache(&dir, ID);
    assert_eq!(link(&dir), Link::KeychainOff);
}

#[test]
fn disconnecting_takes_back_the_key_the_grants_and_what_was_read() {
    let (dir, _, keyring) = setup("disconnect");
    sign_in(&dir, OLD).unwrap();
    // Allowed twice, as an older version's Allow button could.
    grant_destination(&dir, "openrouter.ai", CALL_DATA, UserClick::from_click()).unwrap();
    grant_destination(&dir, "api.example.com", CALL_DATA, UserClick::from_click()).unwrap();
    write_json(&listing_path(&dir, ID), &ListingCache::default()).unwrap();
    assert_eq!(grants(&dir), 2);

    // The keyring won't delete: sending still stops, and it says so.
    keyring.no_write.store(true, Ordering::SeqCst);
    assert_eq!(
        disconnect(&dir).unwrap_err(),
        "The keyring isn't available, so openrouter wasn't removed. Try again when it is."
    );
    assert_eq!(grants(&dir), 0);
    assert_eq!(link(&dir), Link::NotAllowed);

    keyring.no_write.store(false, Ordering::SeqCst);
    disconnect(&dir).unwrap();
    assert_eq!(saved(&dir), None);
    assert_eq!(link(&dir), Link::Off);
    assert!(!listing_path(&dir, ID).exists());
    assert_eq!(load_quota(&dir).openrouter, OpenRouterQuota::default());
    // Another destination's grant is none of its business.
    let ledger = ConsentLedger::load_now(&dir);
    assert!(ledger
        .destination_grant("api.example.com", CALL_DATA)
        .is_some());
    disconnect(&dir).unwrap();
    // A fresh start picks free models again.
    sign_in(&dir, NEW).unwrap();
    assert!(standing(&dir, NOON).openrouter.free_only);
}

#[test]
fn a_pasted_code_buys_the_key_and_a_wrong_one_can_be_tried_again() {
    let (dir, wire, _) = setup("code");
    let code = CodeSignIn::start();
    for bad in ["", "  ", "two words"] {
        assert_eq!(code.key(&dir, bad).unwrap_err(), BAD_CODE);
    }
    assert!(wire.urls().is_empty());
    assert_eq!(
        code.key(&dir, "wrong").unwrap_err(),
        "OpenRouter didn't hand over a key (HTTP 403)"
    );
    let key = code.key(&dir, &format!(" {CODE}\n")).unwrap();
    assert_eq!(key.as_str(), NEW);
    let sent = wire.sent.lock().unwrap();
    let body: Value = serde_json::from_str(&sent.last().unwrap().1).unwrap();
    assert_eq!(body["code_verifier"], code.verifier.as_str());
    assert_eq!(body["code_challenge_method"], "S256");
}

#[test]
fn keys_codes_and_verifiers_reach_no_file() {
    let (dir, wire, _) = setup("leaks");
    let code = CodeSignIn::start();
    let key = code.key(&dir, CODE).unwrap();
    sign_in(&dir, &key).unwrap();
    // An answer that repeats the key is not kept either.
    let echo = format!(r#"{{"data":{{"label":"{NEW}","is_free_tier":true}}}}"#);
    wire.account(Ok(reply(200, &echo)));
    let p = provider(&dir, ID).unwrap();
    check_openrouter(&dir, &p, NOON).unwrap();
    *wire.chat.lock().unwrap() = reply(401, &format!(r#"{{"error":{{"message":"{NEW}"}}}}"#));
    ask(&dir, FREE);
    assert_nowhere(&dir, &[NEW, CODE, &code.verifier]);
    disconnect(&dir).unwrap();
    assert_nowhere(&dir, &[NEW, CODE, &code.verifier]);
}

fn ask(dir: &Path, model: &str) -> ClientError {
    let mut reg = nyx_core::model_registry::Registry::default();
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::OpenAiCompatible,
            vec![listed(FREE, 0), listed(PAID, 50)],
        )],
        &[],
        1,
    );
    save_registry(dir, &reg).unwrap();
    call_model(
        dir,
        "chat:default",
        model,
        None,
        &ResponsesRequest {
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hi".into())],
            }],
            text_format: None,
            model: model.into(),
            effort: None,
            conversation_id: "conv-1".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
        },
        CALL_DATA,
        "conv-1:1",
        &CancelToken::new(),
    )
    .unwrap_err()
}

fn listed(id: &str, price: u64) -> ModelMeta {
    ModelMeta {
        id: id.into(),
        context_length: Some(128_000),
        prices: nyx_core::model_registry::Prices {
            prompt: Some(price),
            cached: Some(price),
            completion: Some(price),
            ..Default::default()
        },
        tool_calling: Some(true),
        ..ModelMeta::default()
    }
}

#[test]
fn a_refused_key_in_use_asks_for_a_reconnect_and_nothing_routes_there() {
    let (dir, wire, _) = setup("refused");
    sign_in(&dir, OLD).unwrap();
    *wire.chat.lock().unwrap() = reply(401, r#"{"error":{"message":"User not found."}}"#);
    ask(&dir, FREE);
    let now = standing(&dir, NOON).openrouter;
    assert!(now.refused && !now.permits(true));
    // The key stays until a new one replaces it.
    assert_eq!(saved(&dir).as_deref(), Some(OLD));

    sign_in(&dir, NEW).unwrap();
    assert!(standing(&dir, NOON).openrouter.permits(true));
    // An answer to a call the old key made is old news.
    let p = provider(&dir, ID).unwrap();
    note_refused_key(&dir, &p, OLD);
    assert!(!load_quota(&dir).openrouter.refused);
    note_refused_key(&dir, &p, NEW);
    assert!(load_quota(&dir).openrouter.refused);
    // The account answering again clears it.
    check_openrouter(&dir, &p, NOON).unwrap();
    assert!(!load_quota(&dir).openrouter.refused);
    wire.account(Ok(reply(401, "{}")));
    assert_eq!(
        check_openrouter(&dir, &p, NOON).unwrap_err(),
        AccountError::Refused
    );
    assert!(load_quota(&dir).openrouter.refused);
}

#[test]
fn a_limit_or_an_empty_balance_keeps_the_key_and_is_noted() {
    let (dir, wire, _) = setup("limits");
    wire.account(Ok(paid_account()));
    connect(&dir, NEW, KeyFrom::SignIn, true, &never, NOON).unwrap();
    let mut slow = reply(429, r#"{"error":{"message":"Rate limit exceeded"}}"#);
    slow.headers = vec![("retry-after".into(), "120".into())];
    *wire.chat.lock().unwrap() = slow;
    let asked = nyx_core::now_ms();
    assert!(matches!(ask(&dir, PAID), ClientError::RateLimited { .. }));
    let q = load_quota(&dir).openrouter;
    assert!((asked + 120_000..=nyx_core::now_ms() + 120_000).contains(&q.limited_until_ms));
    assert!(q.recheck_at_ms > 0 && !q.refused);
    // The same limit on a free model pauses the free models for everyone.
    let ClientError::FreePool(FreeStop::Busy { until_ms }) = ask(&dir, FREE) else {
        panic!("the free models should be busy");
    };
    assert!((asked + 120_000..=nyx_core::now_ms() + 120_000).contains(&until_ms));
    let budget = free_budget::load(&dir);
    assert_eq!(
        budget.snapshot(nyx_core::now_ms()).paused_until_ms,
        until_ms
    );

    free_budget::change(&dir, FreeBudget::new_account);
    *wire.chat.lock().unwrap() = reply(402, r#"{"error":{"message":"Insufficient credits"}}"#);
    ask(&dir, FREE);
    assert_eq!(load_quota(&dir).openrouter.state, OpenRouterState::Negative);
    assert_eq!(saved(&dir).as_deref(), Some(NEW));
    assert_eq!(link(&dir), Link::On);
}

#[test]
fn a_pause_is_as_long_as_openrouter_says_within_a_day() {
    let after = |name: &str, value: &str| pause_ms(&[(name.into(), value.into())], NOON);
    assert_eq!(after("Retry-After", "5"), 5_000);
    assert_eq!(
        after("X-RateLimit-Reset", &(NOON + 9_000).to_string()),
        9_000
    );
    assert_eq!(after("X-RateLimit-Reset", "1"), 60_000);
    assert_eq!(after("Retry-After", "soon"), 60_000);
    assert_eq!(after("Retry-After", "99999999999999999999"), 60_000);
    assert_eq!(after("Retry-After", "9999999"), 86_400_000);
}

#[test]
fn yesterdays_spent_free_day_doesnt_block_today() {
    let (dir, _, _) = setup("midnight");
    sign_in(&dir, NEW).unwrap();
    let mut spent = QuotaLedger {
        openrouter: load_quota(&dir).openrouter,
        ..QuotaLedger::default()
    };
    spent.openrouter.free_daily_remaining = Some(0);
    save_quota(&dir, &spent).unwrap();
    assert!(!standing(&dir, NOON).openrouter.permits(true));
    // 23:59:59 the same day, then midnight UTC.
    let midnight = NOON + 12 * 60 * 60 * 1000;
    assert!(!standing(&dir, midnight - 1).openrouter.permits(true));
    assert!(standing(&dir, midnight).openrouter.permits(true));
}

#[test]
fn free_automatic_never_picks_a_paid_model_even_with_credit() {
    let (dir, wire, _) = setup("free-only");
    wire.account(Ok(paid_account()));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let now = nyx_core::now_ms();
    connect(&dir, NEW, KeyFrom::SignIn, false, &never, now).unwrap();
    let pick = |listed: Vec<ModelMeta>, text: &str| {
        let mut reg = nyx_core::model_registry::Registry::default();
        reg.apply_refresh(
            &[Listing::new(SourceKind::OpenAiCompatible, listed)],
            &[],
            1,
        );
        save_registry(&dir, &reg).unwrap();
        let call = RouteCall {
            provider: "xai",
            class: "chat:default",
            model: crate::DEFAULT_MODEL,
            episode: "free-only-1",
            session: "free-only-1",
            text,
            ctx_tokens: 400,
            providers: true,
            ..RouteCall::default()
        };
        live::decide(&dir, &call, now).route.model
    };
    let both = || vec![listed(FREE, 0), listed(PAID, 50)];
    let hard = "think hard: design a fault-tolerant consensus engine and prove it";
    // Before OpenRouter's list is read, its own free router answers: it alone
    // is known to keep to the account's privacy setting.
    assert_eq!(pick(both(), "hi there!"), "openrouter/openrouter/free");
    assert_eq!(pick(both(), hard), "openrouter/openrouter/free");
    // With no free model at all it still doesn't spend.
    assert_ne!(pick(vec![listed(PAID, 50)], hard), PAID);
    // Nor does a pick made earlier, for a chat or a helper.
    let asked = wire.urls().len();
    assert_eq!(
        ask(&dir, PAID).to_string(),
        "This request was stopped because it would have used a paid model."
    );
    assert_eq!(wire.urls().len(), asked);
    // The same account, once you let paid models in.
    select(&dir, Selection::Auto).unwrap();
    assert_eq!(pick(vec![listed(PAID, 50)], hard), PAID);
}

#[test]
fn a_first_key_that_cant_be_listed_doesnt_stay_in_the_keyring() {
    let (dir, _wire, ring) = setup("no-list");
    // A folder where the list goes: it can't be written.
    let list = providers_path(&dir);
    std::fs::create_dir_all(list.join("in-the-way")).unwrap();
    assert!(sign_in(&dir, NEW).is_err());
    assert_eq!(ring.keys.get(ID).unwrap().as_deref(), None);
}
