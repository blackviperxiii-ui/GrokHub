//! Browser sign-in for remote MCP servers. Discovery from the server's 401,
//! dynamic client registration, authorization code + PKCE S256 on a loopback
//! redirect, and refresh. The sign-in is sealed with the keyring key next to
//! the connection tokens (`harness::seal_mcp_signin`), never written plain.
//! Every request is a handshake-class send (no user data) behind the
//! EgressGuard, like `http::connect`.

use std::io::Read;
use std::time::Duration;

use grokhub_core::mcp_oauth::{
    auth_server_metadata_urls, authorize_url, challenge_resource_metadata, challenge_scope,
    code_form, endpoint_allowed, parse_auth_server, parse_registration, parse_resource_metadata,
    pick_scope, refresh_form, registration_request, resource_for, resource_metadata_urls,
    signed_in_line, split_origin, AuthServer, Authorize, Client, McpSignIn,
};
use serde_json::Value;

use super::http::{agent, guard_handshake};
use super::rpc;

/// How long the loopback waits for the browser to come back.
pub(super) const LOOPBACK_SECS: u64 = 300;
const BODY_CAP: u64 = 256 * 1024;
const REQUEST_SECS: u64 = 20;

fn read_capped(resp: grokhub_core::http::Response) -> Value {
    let mut buf = Vec::new();
    let _ = resp.into_reader().take(BODY_CAP).read_to_end(&mut buf);
    serde_json::from_slice(&buf).unwrap_or(Value::Null)
}

/// A metadata document, or `None` when the server has none at this URL.
fn get_json(url: &str) -> Result<Option<Value>, String> {
    guard_handshake(url)?;
    let resp = agent(Duration::from_secs(REQUEST_SECS))
        .get(url)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(REQUEST_SECS))
        .any_status()
        .call();
    match resp {
        Ok(r) if r.status() >= 400 => Ok(None),
        Ok(r) => Ok(Some(read_capped(r)).filter(Value::is_object)),
        Err(err) => Err(err.to_string()),
    }
}

/// A POST and the HTTP status the server answered with, plus its JSON body.
fn post_status(url: &str, ctype: &str, body: &str) -> Result<(u16, Value), String> {
    guard_handshake(url)?;
    let resp = agent(Duration::from_secs(REQUEST_SECS))
        .post(url)
        .header("Content-Type", ctype)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(REQUEST_SECS))
        .any_status()
        .send_string(body);
    match resp {
        Ok(r) => {
            let status = r.status();
            Ok((status, read_capped(r)))
        }
        Err(err) => Err(err.to_string()),
    }
}

fn post(url: &str, ctype: &str, body: &str) -> Result<(bool, Value), String> {
    post_status(url, ctype, body).map(|(status, v)| (status < 400, v))
}

fn form_error(v: &Value, fallback: &str) -> String {
    v.get("error_description")
        .or_else(|| v.get("error"))
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_string()
}

/// The `WWW-Authenticate` of the server's 401 to an unsigned `initialize`.
/// No version is negotiated yet, so the header names the one asked for.
/// The `resource` (RFC 8707) goes on the authorize link, the code exchange
/// and every refresh (`authorize_url`, `code_form`, `refresh_form`).
fn probe(url: &str) -> Option<String> {
    guard_handshake(url).ok()?;
    let body = rpc::request(0, "initialize", rpc::initialize_params()).to_string();
    let resp = agent(Duration::from_secs(REQUEST_SECS))
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", rpc::LATEST)
        .timeout(Duration::from_secs(REQUEST_SECS))
        .any_status()
        .send_string(&body);
    match resp {
        Ok(r) if r.status() == 401 => r.header("www-authenticate").map(str::to_string),
        _ => None,
    }
}

/// The authorization server and the scope to ask for. A server with no
/// protected resource metadata (the 2025-03-26 spec) is its own sign-in server.
fn discover(server: &str, url: &str) -> Result<(AuthServer, Option<String>), String> {
    let challenge = probe(url);
    let mut prm: Vec<String> = challenge
        .as_deref()
        .and_then(challenge_resource_metadata)
        .into_iter()
        .collect();
    prm.extend(resource_metadata_urls(url));
    let mut issuer = None;
    let mut resource_scopes = Vec::new();
    for at in prm.iter().filter(|u| endpoint_allowed(u, url)) {
        if let Some(doc) = get_json(at)? {
            let (found, scopes) = parse_resource_metadata(&doc)?;
            issuer = Some(found);
            resource_scopes = scopes;
            break;
        }
    }
    let issuer = match issuer {
        Some(found) => found,
        None => split_origin(url)
            .map(|(origin, _)| origin)
            .ok_or("its url is not http or https")?,
    };
    for at in auth_server_metadata_urls(&issuer)
        .iter()
        .filter(|u| endpoint_allowed(u, url))
    {
        if let Some(doc) = get_json(at)? {
            let found = parse_auth_server(&doc, url)?;
            let scope = pick_scope(
                challenge.as_deref().and_then(challenge_scope).as_deref(),
                &resource_scopes,
                &found.scopes_supported,
            );
            return Ok((found, scope));
        }
    }
    Err(format!("{server} doesn't offer a browser sign-in"))
}

/// When true (tests only), a [`Seal::KeepGate`] save parks like production.
#[cfg(test)]
pub(crate) static TEST_CREDENTIALS_REQUIRED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Who is sealing the sign-in. A browser sign-in the user just finished is
/// the approval, so it does not post a second card. A refresh or an
/// agent-started seal still waits on the credentials park.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Seal {
    UserFinished,
    KeepGate,
}

fn credentials_before_save(server: &str, what: &str, seal: Seal) -> Result<(), String> {
    if seal == Seal::UserFinished {
        return Ok(());
    }
    #[cfg(test)]
    if !TEST_CREDENTIALS_REQUIRED.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    use crate::harness::{post_park, wait_park, ParkRequest};
    let config = crate::perm::config_dir();
    let id = format!("mcp-oauth-{}-{}", server, grokhub_core::pkce::oauth_nonce());
    let req = ParkRequest {
        id: id.clone(),
        path: "E".into(),
        tool: "mcp_sign_in".into(),
        action: format!("{what} for {server}"),
        class: "credentials".into(),
        ts_ms: grokhub_core::now_ms(),
    };
    post_park(&config, &req)?;
    if wait_park(
        &config,
        &id,
        crate::harness::APPROVAL_TTL,
        Duration::from_millis(200),
        &mut || false,
    ) {
        Ok(())
    } else {
        Err(format!("{server}: saving sign-in was denied"))
    }
}

fn save(server: &str, signin: &McpSignIn, seal: Seal) -> Result<(), String> {
    credentials_before_save(server, "seal the browser sign-in", seal)?;
    let json = serde_json::to_string(signin).map_err(|e| e.to_string())?;
    crate::harness::seal_mcp_signin(&crate::perm::config_dir(), server, &json)
}

/// The sign-in sealed for `server`, if any.
pub(super) fn load(server: &str) -> Option<McpSignIn> {
    let json = crate::harness::open_mcp_signin(&crate::perm::config_dir(), server)?;
    serde_json::from_str(&json).ok()
}

pub(super) fn forget(server: &str) {
    crate::harness::forget_mcp_signin(&crate::perm::config_dir(), server);
}

/// The client id a server with no dynamic registration signs in with: one the
/// catalog carries for it, else there is nothing to open.
fn preset_client(server: &str, preset: Option<&str>) -> Result<Client, String> {
    preset
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| Client {
            client_id: id.to_string(),
            client_secret: None,
        })
        .ok_or_else(|| {
            format!(
                "{server} can't sign in through the browser: it needs a client id that {product} can't register on its own. Paste a token on its row under MCPs & Connectors instead",
                product = grokhub_core::brand::product_name()
            )
        })
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_STATE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn new_state() -> String {
    #[cfg(test)]
    if let Some(state) = TEST_STATE.with(|s| s.borrow().clone()) {
        return state;
    }
    grokhub_core::pkce::oauth_nonce()
}

/// A browser that would not open leaves the user the sign-in page itself,
/// to copy into a browser by hand. Only an https page is offered.
fn with_copyable_link(err: &str, link: &str) -> String {
    if !link.starts_with("https://") {
        return err.to_string();
    }
    format!(
        "{}. Open this link in your browser to finish signing in: {link}",
        err.trim_end_matches('.')
    )
}

/// Sign in to `server` at `url` in the browser `open` launches. Returns the
/// line naming the account ("Signed in to Linear as ada@example.com").
/// Ends once `stop` says so (Decline on the chat sign-in card), so cancel
/// leaves no half-finished OAuth wait.
pub(super) fn sign_in_until(
    server: &str,
    url: &str,
    open: &dyn Fn(&str) -> Result<(), String>,
    wait: Duration,
    stop: &dyn Fn() -> bool,
    seal: Seal,
    preset_client_id: Option<&str>,
) -> Result<String, String> {
    let (listener, redirect) = crate::loopback::bind()?;
    let (auth, scope) = discover(server, url)?;
    let client = match auth.registration_endpoint.as_deref() {
        Some(register) => {
            let (ok, v) = post(
                register,
                "application/json",
                &registration_request(&redirect).to_string(),
            )?;
            if !ok {
                return Err(format!(
                    "{server} refused to register {product}: {}",
                    form_error(&v, "no reason given"),
                    product = grokhub_core::brand::product_name()
                ));
            }
            parse_registration(&v)?
        }
        None => preset_client(server, preset_client_id)?,
    };
    let resource = resource_for(url);
    let verifier = grokhub_core::pkce::pkce_verifier();
    let challenge = grokhub_core::pkce::pkce_challenge(&verifier);
    let state = new_state();
    let link = authorize_url(&Authorize {
        authorization_endpoint: &auth.authorization_endpoint,
        client_id: &client.client_id,
        redirect_uri: &redirect,
        code_challenge: &challenge,
        state: &state,
        scope: scope.as_deref(),
        resource: &resource,
    });
    open(&link).map_err(|err| with_copyable_link(&err, &link))?;
    let code = crate::loopback::wait_code_until(
        &listener,
        &state,
        &format!("{server} sign-in"),
        wait,
        stop,
    )?;
    let (ok, v) = post(
        &auth.token_endpoint,
        "application/x-www-form-urlencoded",
        &code_form(&code, &verifier, &redirect, &client, &resource),
    )?;
    if !ok {
        return Err(format!(
            "{server} sign-in failed: {}",
            form_error(&v, "the code was refused")
        ));
    }
    let tokens = grokhub_core::oauth::parse_token_json(&v, grokhub_core::now_ms())?;
    let signin = McpSignIn::new(&client, &auth.token_endpoint, &resource, tokens);
    save(server, &signin, seal)?;
    Ok(signed_in_line(server, signin.account.as_deref()))
}

fn refresh_lock_for(server: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(server.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// What every "the grant is gone" error from [`refresh`] and [`refresh_now`]
/// says after the server's name. [`sign_in_is_gone`] looks for it.
const SIGN_IN_AGAIN: &str = ": sign in again";

/// True for the error of a sign-in that can't be renewed (the server revoked
/// the grant, or never gave a refresh token): only a new browser sign-in
/// fixes it. A server that was down or slow is not this.
pub(super) fn sign_in_is_gone(err: &str) -> bool {
    err.contains(SIGN_IN_AGAIN)
}

/// A refused refresh is the grant being gone when the server answered 4xx
/// (not a timeout or a rate limit). A 5xx or 429 is its bad moment: the
/// stored sign-in stays so the next try can renew it.
fn grant_refused(status: u16) -> bool {
    (400..500).contains(&status) && status != 408 && status != 429
}

fn refresh(server: &str, signin: &mut McpSignIn) -> Result<(), String> {
    let token = signin
        .refresh_token
        .clone()
        .ok_or_else(|| format!("{server}{SIGN_IN_AGAIN}"))?;
    let (status, v) = post_status(
        &signin.token_endpoint,
        "application/x-www-form-urlencoded",
        &refresh_form(&token, &signin.client(), &signin.resource),
    )?;
    if status >= 400 {
        let why = form_error(&v, "the refresh was refused");
        return Err(if grant_refused(status) {
            format!("{server}{SIGN_IN_AGAIN} ({why})")
        } else {
            format!("{server}: the sign-in couldn't be renewed just now ({why})")
        });
    }
    signin.take_tokens(grokhub_core::oauth::parse_token_json(
        &v,
        grokhub_core::now_ms(),
    )?);
    // The user is not in this sign-in. The credentials park stays.
    save(server, signin, Seal::KeepGate)
}

/// The bearer token for `server` at `url`, refreshed first when it is about to
/// expire. `None` when there is no sign-in for this URL.
pub(super) fn bearer(server: &str, url: &str) -> Option<String> {
    let mut signin = load(server)?;
    let resource = resource_for(url);
    if signin.resource != resource {
        return None;
    }
    if signin.needs_refresh(grokhub_core::now_ms()) {
        let lock = refresh_lock_for(server);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(latest) = load(server).filter(|s| s.resource == resource) {
            signin = latest;
        }
        if signin.needs_refresh(grokhub_core::now_ms()) {
            // A failed refresh keeps the old token; the server's 401 then asks for a new sign-in.
            let _ = refresh(server, &mut signin);
        }
    }
    Some(signin.access_token)
}

/// After a 401: refresh now and hand back the new token. When the server
/// says the grant is gone (revoked, or no refresh token), the stale sealed
/// sign-in is forgotten so the row reads "needs a sign-in" and its Sign in
/// button starts a fresh browser sign-in, instead of the dead token being
/// retried on every Reconnect.
pub(super) fn refresh_now(server: &str, url: &str) -> Result<String, String> {
    let lock = refresh_lock_for(server);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut signin = load(server)
        .filter(|s| s.resource == resource_for(url))
        .ok_or_else(|| format!("{server}{SIGN_IN_AGAIN}"))?;
    match refresh(server, &mut signin) {
        Ok(()) => Ok(signin.access_token),
        Err(err) => {
            if sign_in_is_gone(&err) {
                forget(server);
            }
            Err(err)
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::harness as hx;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// What the mock OAuth server answers with. `Default` is the plain
    /// registering server the older tests use.
    #[derive(Clone)]
    pub(crate) struct Fixture {
        /// The client id registration hands out, and the token step wants.
        pub client_id: String,
        /// The code the token step accepts.
        pub code: String,
        /// An authorization endpoint on another host (the provider's page).
        pub authorize: Option<String>,
        /// False: the metadata omits `registration_endpoint`.
        pub registers: bool,
        /// Tool names `tools/list` answers with.
        pub tools: Vec<String>,
        /// The access token the token step hands out.
        pub access_token: String,
    }

    impl Default for Fixture {
        fn default() -> Self {
            Self {
                client_id: "dcr-client-1".into(),
                code: "good-code".into(),
                authorize: None,
                registers: true,
                tools: vec!["echo".into()],
                access_token: "at-1".into(),
            }
        }
    }

    /// A remote MCP server that is its own OAuth server (RFC 9728 metadata,
    /// RFC 8414 metadata, registration, token). `/mcp` wants `Bearer <live>`.
    pub(crate) struct AuthMcp {
        pub port: u16,
        /// The access token `/mcp` accepts now.
        pub live: Arc<Mutex<String>>,
        pub refreshes: Arc<AtomicUsize>,
        pub tool_calls: Arc<AtomicUsize>,
        pub seen: Arc<Mutex<Vec<String>>>,
        /// When set, `/mcp` stays 401 even with the live bearer.
        pub down: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
    }

    impl AuthMcp {
        pub fn start() -> Self {
            Self::start_with(Fixture::default())
        }

        pub fn start_with(fixture: Fixture) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let me = Self {
                port,
                live: Arc::new(Mutex::new(fixture.access_token.clone())),
                refreshes: Arc::new(AtomicUsize::new(0)),
                tool_calls: Arc::new(AtomicUsize::new(0)),
                seen: Arc::new(Mutex::new(Vec::new())),
                down: Arc::new(AtomicBool::new(false)),
                stop: Arc::new(AtomicBool::new(false)),
            };
            let (live, refreshes, calls, seen, down, stop) = (
                me.live.clone(),
                me.refreshes.clone(),
                me.tool_calls.clone(),
                me.seen.clone(),
                me.down.clone(),
                me.stop.clone(),
            );
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((sock, _)) => serve(
                            sock, port, &fixture, &live, &refreshes, &calls, &seen, &down,
                        ),
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
            me
        }

        pub fn url(&self) -> String {
            format!("http://auth-mcp.example.test:{}/mcp", self.port)
        }
    }

    impl Drop for AuthMcp {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    fn reply(sock: &mut TcpStream, status: &str, extra: &str, body: &str) {
        let _ = write!(
            sock,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn serve(
        mut sock: TcpStream,
        port: u16,
        fixture: &Fixture,
        live: &Mutex<String>,
        refreshes: &AtomicUsize,
        calls: &AtomicUsize,
        seen: &Mutex<Vec<String>>,
        down: &AtomicBool,
    ) {
        let _ = sock.set_nonblocking(false);
        let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(sock.try_clone().unwrap());
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return;
        }
        let mut len = 0usize;
        let mut auth = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                len = v.trim().parse().unwrap_or(0);
            }
            if lower.starts_with("authorization:") {
                auth = line["authorization:".len()..].trim().to_string();
            }
        }
        let mut body = vec![0u8; len];
        let _ = reader.read_exact(&mut body);
        let body = String::from_utf8_lossy(&body).into_owned();
        let mut parts = first.split_whitespace();
        let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        seen.lock().unwrap().push(format!("{method} {path}"));
        let base = format!("http://auth-mcp.example.test:{port}");
        match (method, path) {
            ("GET", "/.well-known/oauth-protected-resource/mcp") => reply(
                &mut sock,
                "200 OK",
                "",
                &json!({"resource": format!("{base}/mcp"), "authorization_servers": [base], "scopes_supported": ["mcp:tools"]}).to_string(),
            ),
            ("GET", "/.well-known/oauth-authorization-server") => {
                let mut meta = json!({
                    "issuer": base,
                    "authorization_endpoint": fixture
                        .authorize
                        .clone()
                        .unwrap_or_else(|| format!("{base}/authorize")),
                    "token_endpoint": format!("{base}/token"),
                    "code_challenge_methods_supported": ["S256"],
                });
                if fixture.registers {
                    meta["registration_endpoint"] = json!(format!("{base}/register"));
                }
                reply(&mut sock, "200 OK", "", &meta.to_string())
            }
            ("POST", "/register") => {
                let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                assert_eq!(req["token_endpoint_auth_method"], "none");
                reply(&mut sock, "201 Created", "", &json!({"client_id": fixture.client_id}).to_string())
            }
            ("POST", "/token") => {
                let resource = format!("resource={}", grokhub_core::pkce::urlencode(&format!("{base}/mcp")));
                if body.contains("grant_type=authorization_code") && body.contains(&format!("code={}", fixture.code)) && body.contains(&format!("client_id={}", fixture.client_id)) && body.contains(&resource) {
                    *live.lock().unwrap() = fixture.access_token.clone();
                    reply(&mut sock, "200 OK", "", &json!({"access_token": fixture.access_token, "refresh_token": "rt-1", "expires_in": 3600}).to_string())
                } else if body.contains("grant_type=refresh_token") && body.contains("refresh_token=rt-1") && body.contains(&resource) {
                    refreshes.fetch_add(1, Ordering::SeqCst);
                    *live.lock().unwrap() = "at-2".into();
                    reply(&mut sock, "200 OK", "", &json!({"access_token": "at-2", "expires_in": 3600}).to_string())
                } else {
                    reply(&mut sock, "400 Bad Request", "", &json!({"error": "invalid_grant"}).to_string())
                }
            }
            ("POST", "/mcp") => {
                if down.load(Ordering::SeqCst) || auth != format!("Bearer {}", live.lock().unwrap())
                {
                    let challenge = format!(
                        "WWW-Authenticate: Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"mcp:tools\"\r\n"
                    );
                    return reply(&mut sock, "401 Unauthorized", &challenge, "");
                }
                let msg: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                let result = match msg["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"protocolVersion": rpc::LATEST, "capabilities": {}, "serverInfo": {"name": "auth", "version": "0"}}),
                    "tools/list" => json!({"tools": fixture.tools.iter().map(|name| json!({"name": name, "description": "A tool", "inputSchema": {"type": "object"}})).collect::<Vec<_>>()}),
                    "tools/call" => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        json!({"content": [{"type": "text", "text": "signed call"}]})
                    }
                    _ => json!({}),
                };
                if id.is_null() {
                    reply(&mut sock, "202 Accepted", "", "")
                } else {
                    reply(&mut sock, "200 OK", "", &json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
                }
            }
            _ => reply(&mut sock, "404 Not Found", "", ""),
        }
    }

    fn query_param(url: &str, key: &str) -> String {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == key {
                    return v.replace("%3A", ":").replace("%2F", "/");
                }
            }
        }
        String::new()
    }

    fn sign_in(
        server: &str,
        url: &str,
        open: &dyn Fn(&str) -> Result<(), String>,
        wait: Duration,
    ) -> Result<String, String> {
        sign_in_until(server, url, open, wait, &|| false, Seal::UserFinished, None)
    }

    /// An agent-started sign-in: the credentials park stays.
    fn sign_in_agent(
        server: &str,
        url: &str,
        open: &dyn Fn(&str) -> Result<(), String>,
        wait: Duration,
    ) -> Result<String, String> {
        sign_in_until(server, url, open, wait, &|| false, Seal::KeepGate, None)
    }

    /// A fixed OAuth `state` for this test thread, so a test can assert the
    /// literal value on the authorize link. Cleared on drop.
    pub(crate) struct FixedState;

    impl FixedState {
        pub(crate) fn set(state: &str) -> Self {
            TEST_STATE.with(|s| *s.borrow_mut() = Some(state.to_string()));
            Self
        }
    }

    impl Drop for FixedState {
        fn drop(&mut self) {
            TEST_STATE.with(|s| *s.borrow_mut() = None);
        }
    }

    struct GateFlag;
    impl Drop for GateFlag {
        fn drop(&mut self) {
            TEST_CREDENTIALS_REQUIRED.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    fn require_gate() -> GateFlag {
        TEST_CREDENTIALS_REQUIRED.store(true, std::sync::atomic::Ordering::SeqCst);
        GateFlag
    }

    /// The browser: approve at once by calling the loopback with `code`.
    pub(crate) fn approving_browser(code: &'static str) -> impl Fn(&str) -> Result<(), String> {
        move |link: &str| {
            let redirect = query_param(link, "redirect_uri");
            let state = query_param(link, "state");
            let target = redirect.trim_start_matches("http://").to_string();
            let (host, path) = target.split_once('/').unwrap();
            let (host, path) = (host.to_string(), path.to_string());
            std::thread::spawn(move || {
                let mut sock = TcpStream::connect(&host).unwrap();
                let _ = write!(
                    sock,
                    "GET /{path}?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
                );
                let mut sink = String::new();
                let _ = sock.read_to_string(&mut sink);
            });
            Ok(())
        }
    }

    #[test]
    fn a_401_server_signs_in_with_registration_pkce_and_a_sealed_token() {
        let dir = hx::test_dir("mcp-oauth-signin");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        let opened = Arc::new(Mutex::new(String::new()));
        let seen_link = opened.clone();
        let approve = approving_browser("good-code");
        let line = sign_in(
            "linear",
            &server.url(),
            &move |link| {
                *seen_link.lock().unwrap() = link.to_string();
                approve(link)
            },
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(line, "Signed in to linear");
        let link = opened.lock().unwrap().clone();
        let base = format!("http://auth-mcp.example.test:{}", server.port);
        assert!(link.starts_with(&format!("{base}/authorize?response_type=code&client_id=dcr-client-1&redirect_uri=http%3A%2F%2F127.0.0.1%3A")), "{link}");
        assert!(link.contains("&code_challenge_method=S256&"), "{link}");
        assert!(
            link.contains("&scope=mcp%3Atools&"),
            "the 401's scope: {link}"
        );
        assert!(
            link.ends_with(&format!(
                "&resource={}",
                grokhub_core::pkce::urlencode(&format!("{base}/mcp"))
            )),
            "{link}"
        );
        assert_eq!(
            server.seen.lock().unwrap().clone(),
            vec![
                "POST /mcp".to_string(),
                "GET /.well-known/oauth-protected-resource/mcp".into(),
                "GET /.well-known/oauth-authorization-server".into(),
                "POST /register".into(),
                "POST /token".into(),
            ]
        );
        let signin = load("linear").expect("sealed sign-in opens");
        assert_eq!(
            (
                signin.client_id.as_str(),
                signin.access_token.as_str(),
                signin.refresh_token.as_deref()
            ),
            ("dcr-client-1", "at-1", Some("rt-1"))
        );
        assert_eq!(bearer("linear", &server.url()).as_deref(), Some("at-1"));
        assert_eq!(
            bearer("linear", "http://elsewhere.example.test/mcp"),
            None,
            "a sign-in is for its own URL"
        );
        // Nothing of the token is on disk in the clear.
        let sealed =
            std::fs::read_to_string(dir.join("connection-tokens").join("linear.signin.sealed"))
                .unwrap();
        assert!(
            !sealed.contains("at-1")
                && !sealed.contains("rt-1")
                && !sealed.contains("dcr-client-1")
        );
        // Five handshake-class lines, no user data.
        let log = hx::read_egress(&dir);
        assert_eq!(log.len(), 5, "{log:?}");
        assert!(
            log.iter()
                .all(|l| l.dest == "auth-mcp.example.test" && l.data_classes.is_empty()),
            "{log:?}"
        );
        forget("linear");
        assert!(load("linear").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    const GITHUB_AUTHORIZE: &str = "https://github.com/login/oauth/authorize";

    fn github_fixture() -> Fixture {
        Fixture {
            client_id: "test-client".into(),
            code: "test-code".into(),
            authorize: Some(GITHUB_AUTHORIZE.into()),
            registers: false,
            ..Fixture::default()
        }
    }

    #[test]
    fn a_server_with_no_registration_still_opens_the_browser_with_the_catalog_client() {
        let dir = hx::test_dir("mcp-oauth-no-dcr");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _state = FixedState::set("abc123");
        let server = AuthMcp::start_with(github_fixture());
        let opened = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_link = opened.clone();
        let approve = approving_browser("test-code");
        let line = sign_in_until(
            "github",
            &server.url(),
            &move |link| {
                seen_link.lock().unwrap().push(link.to_string());
                approve(link)
            },
            Duration::from_secs(10),
            &|| false,
            Seal::UserFinished,
            Some("test-client"),
        )
        .unwrap();
        assert_eq!(line, "Signed in to github");
        let links = opened.lock().unwrap().clone();
        assert_eq!(links.len(), 1, "{links:?}");
        assert!(
            links[0].starts_with(&format!(
                "{GITHUB_AUTHORIZE}?response_type=code&client_id=test-client&"
            )),
            "{}",
            links[0]
        );
        assert_eq!(query_param(&links[0], "state"), "abc123");
        let requests = server.seen.lock().unwrap().clone();
        assert!(
            !requests.contains(&"POST /register".to_string()),
            "{requests:?}"
        );
        assert!(
            requests.contains(&"POST /token".to_string()),
            "{requests:?}"
        );
        let signin = load("github").expect("sealed sign-in opens");
        assert_eq!(
            (signin.client_id.as_str(), signin.client_secret.as_deref()),
            ("test-client", None)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_with_no_registration_and_no_catalog_client_opens_nothing() {
        let dir = hx::test_dir("mcp-oauth-no-dcr-no-client");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start_with(github_fixture());
        let opened = Arc::new(AtomicUsize::new(0));
        let count = opened.clone();
        let err = sign_in(
            "github",
            &server.url(),
            &move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(
            err,
            format!(
                "github can't sign in through the browser: it needs a client id that {} can't register on its own. Paste a token on its row under MCPs & Connectors instead",
                grokhub_core::brand::product_name()
            )
        );
        assert_eq!(opened.load(Ordering::SeqCst), 0);
        assert!(load("github").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_browser_that_will_not_open_leaves_the_https_link_to_copy() {
        let dir = hx::test_dir("mcp-oauth-open-fails");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _state = FixedState::set("abc123");
        let server = AuthMcp::start_with(Fixture {
            registers: true,
            ..github_fixture()
        });
        let passed = Arc::new(Mutex::new(String::new()));
        let seen_link = passed.clone();
        let started = std::time::Instant::now();
        let err = sign_in(
            "github",
            &server.url(),
            &move |link| {
                *seen_link.lock().unwrap() = link.to_string();
                Err("Couldn't open the browser: test-fail".into())
            },
            Duration::from_secs(30),
        )
        .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "no hang on the wait"
        );
        let link = passed.lock().unwrap().clone();
        assert!(link.starts_with(&format!("{GITHUB_AUTHORIZE}?")), "{link}");
        assert_eq!(
            err,
            format!("Couldn't open the browser: test-fail. Open this link in your browser to finish signing in: {link}")
        );
        assert!(load("github").is_none());

        let plain = AuthMcp::start();
        let err = sign_in(
            "linear",
            &plain.url(),
            &|_| Err("Couldn't open the browser: test-fail".into()),
            Duration::from_secs(30),
        )
        .unwrap_err();
        assert_eq!(
            err, "Couldn't open the browser: test-fail",
            "an http page is never offered to copy"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_wrong_state_or_a_refused_code_signs_nothing_in() {
        let dir = hx::test_dir("mcp-oauth-refused");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        let err = sign_in(
            "linear",
            &server.url(),
            &approving_browser("bad-code"),
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert_eq!(err, "linear sign-in failed: invalid_grant");
        assert!(load("linear").is_none());
        let forged = |link: &str| {
            let forged = link.replace("state=", "state=x");
            approving_browser("good-code")(&forged)
        };
        let err = sign_in("linear", &server.url(), &forged, Duration::from_secs(10)).unwrap_err();
        assert_eq!(err, "linear sign-in state did not match");
        assert!(load("linear").is_none());
        let err = sign_in(
            "linear",
            &server.url(),
            &|_: &str| Ok(()),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err, "linear sign-in timed out");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn denied_sign_in_save_parks_credentials_and_seals_nothing() {
        // Updated for Order 0.075: a user-finished sign-in no longer posts
        // this park (see `a_finished_user_sign_in_seals_with_no_park`). This
        // test now covers an agent-started sign-in, which still parks once
        // and seals nothing on Deny.
        let _gate = require_gate();
        let dir = hx::test_dir("mcp-oauth-deny-save");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        let root = dir.clone();
        let waiter = std::thread::spawn(move || {
            for _ in 0..400 {
                if let Some(req) = crate::harness::pending_parks(&root).pop() {
                    assert_eq!(
                        (req.class.as_str(), req.tool.as_str(), req.action.as_str()),
                        (
                            "credentials",
                            "mcp_sign_in",
                            "seal the browser sign-in for linear"
                        )
                    );
                    let _ = crate::harness::answer_park(&root, &req.id, false);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no credentials park");
        });
        let err = sign_in_agent(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap_err();
        waiter.join().unwrap();
        assert_eq!(err, "linear: saving sign-in was denied");
        assert!(load("linear").is_none());
        assert!(crate::harness::pending_parks(&dir).is_empty());
        assert!(
            !dir.join("connection-tokens")
                .join("linear.signin.sealed")
                .exists(),
            "denied save must not write a sealed sign-in"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_finished_user_sign_in_seals_with_no_park() {
        let _gate = require_gate();
        let dir = hx::test_dir("mcp-oauth-user-no-park");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        let line = sign_in(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(line, "Signed in to linear");
        assert!(
            crate::harness::pending_parks(&dir).is_empty(),
            "a finished user sign-in posts no approval"
        );
        let signin = load("linear").expect("sealed");
        assert_eq!(signin.access_token.as_str(), "at-1");
        assert!(dir
            .join("connection-tokens")
            .join("linear.signin.sealed")
            .is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_sign_in_posts_no_park_and_seals_nothing() {
        let _gate = require_gate();
        let dir = hx::test_dir("mcp-oauth-fail-no-park");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        let err = sign_in(
            "linear",
            &server.url(),
            &approving_browser("bad-code"),
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert_eq!(err, "linear sign-in failed: invalid_grant");
        assert!(load("linear").is_none());
        assert!(crate::harness::pending_parks(&dir).is_empty());
        let err = sign_in(
            "linear",
            &server.url(),
            &|_: &str| Ok(()),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err, "linear sign-in timed out");
        assert!(load("linear").is_none());
        assert!(crate::harness::pending_parks(&dir).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refresh_keeps_the_credentials_park_and_a_deny_keeps_the_old_token() {
        let dir = hx::test_dir("mcp-oauth-refresh-gate");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        sign_in(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap();
        let mut signin = load("linear").unwrap();
        signin.expires_at = Some(grokhub_core::now_ms());
        save("linear", &signin, Seal::UserFinished).unwrap();
        let _gate = require_gate();
        let root = dir.clone();
        let waiter = std::thread::spawn(move || {
            for _ in 0..400 {
                if let Some(req) = crate::harness::pending_parks(&root).pop() {
                    assert_eq!(req.class, "credentials");
                    assert_eq!(req.action, "seal the browser sign-in for linear");
                    let _ = crate::harness::answer_park(&root, &req.id, false);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no credentials park");
        });
        let err = refresh_now("linear", &server.url()).unwrap_err();
        waiter.join().unwrap();
        assert_eq!(err, "linear: saving sign-in was denied");
        assert_eq!(load("linear").unwrap().access_token, "at-1");
        assert!(crate::harness::pending_parks(&dir).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refresh_swaps_the_token_and_keeps_the_refresh_token() {
        let dir = hx::test_dir("mcp-oauth-refresh");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        sign_in(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap();
        // Due to expire: the next bearer refreshes first.
        let mut signin = load("linear").unwrap();
        signin.expires_at = Some(grokhub_core::now_ms());
        save("linear", &signin, Seal::UserFinished).unwrap();
        assert_eq!(bearer("linear", &server.url()).as_deref(), Some("at-2"));
        assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
        let after = load("linear").unwrap();
        assert_eq!(
            (after.access_token.as_str(), after.refresh_token.as_deref()),
            ("at-2", Some("rt-1"))
        );
        assert_eq!(
            bearer("linear", &server.url()).as_deref(),
            Some("at-2"),
            "fresh: no second refresh"
        );
        assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_revoked_grant_forgets_the_sign_in_and_says_sign_in_again() {
        let dir = hx::test_dir("mcp-oauth-revoked-grant");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        sign_in(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap();
        // The server revoked the grant: it refuses this refresh token with 400 invalid_grant.
        let mut signin = load("linear").unwrap();
        signin.refresh_token = Some("rt-revoked".into());
        save("linear", &signin, Seal::UserFinished).unwrap();
        let err = refresh_now("linear", &server.url()).unwrap_err();
        assert_eq!(err, "linear: sign in again (invalid_grant)");
        assert!(sign_in_is_gone(&err));
        assert!(load("linear").is_none(), "the stale sign-in is cleared");
        assert_eq!(bearer("linear", &server.url()), None);
        let again = refresh_now("linear", &server.url()).unwrap_err();
        assert_eq!(again, "linear: sign in again");
        assert!(sign_in_is_gone(&again));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_4xx_answer_means_the_grant_is_gone() {
        for gone in [400u16, 401, 403] {
            assert!(grant_refused(gone), "{gone}");
        }
        for kept in [408u16, 429, 500, 502, 503] {
            assert!(!grant_refused(kept), "{kept}");
        }
        assert!(!sign_in_is_gone(
            "linear: the sign-in couldn't be renewed just now (server_error)"
        ));
        assert!(!sign_in_is_gone("linear: saving sign-in was denied"));
    }

    #[test]
    fn concurrent_expired_bearer_calls_serialize_to_one_refresh() {
        let dir = hx::test_dir("mcp-oauth-concurrent-refresh");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = AuthMcp::start();
        sign_in(
            "linear",
            &server.url(),
            &approving_browser("good-code"),
            Duration::from_secs(10),
        )
        .unwrap();
        let mut signin = load("linear").unwrap();
        signin.expires_at = Some(grokhub_core::now_ms());
        save("linear", &signin, Seal::UserFinished).unwrap();
        let url = server.url();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let t1 = std::thread::spawn({
            let (dir, url, barrier) = (dir.clone(), url.clone(), barrier.clone());
            move || {
                let _cfg = crate::perm::ConfigGuard::set(&dir);
                barrier.wait();
                bearer("linear", &url)
            }
        });
        let t2 = std::thread::spawn({
            let (dir, url, barrier) = (dir.clone(), url.clone(), barrier.clone());
            move || {
                let _cfg = crate::perm::ConfigGuard::set(&dir);
                barrier.wait();
                bearer("linear", &url)
            }
        });
        assert_eq!(t1.join().unwrap().as_deref(), Some("at-2"));
        assert_eq!(t2.join().unwrap().as_deref(), Some("at-2"));
        assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
