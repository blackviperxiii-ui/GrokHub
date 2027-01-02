//! ChatGPT plan via Sign in with ChatGPT. Tokens and the issued client id live
//! in the OS keyring only. Inference goes to `https://api.openai.com/v1/responses`.
//! The OpenAI API-key provider stays the fallback when no plan is signed in.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use nyx_core::chatgpt_siwc::{
    authorize_url, code_form, issued_client_id, new_host_id, parse_jwks, parse_plan_models,
    plan_error_message, plan_responses_body, refresh_form, revoke_form, scope_allows_plan,
    verify_id_token, CALLBACK_PATH, DISCOVERY_URL, DYNAMIC_CLIENT, MODELS_URL, RESPONSES_URL,
    TOKEN_URL,
};
use nyx_core::http;
use nyx_core::model_registry::{CatalogSource, Listing, ModelMeta, Prices, SourceKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client::{
    CancelToken, ClientError, InputItem, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::harness::{self as hx, ConsentLedger, DataClass};
use crate::loopback;
#[cfg(test)]
use crate::route::providers::MemoryVault;
use crate::route::providers::{KeyVault, OsKeyVault, CALL_DATA};
use crate::sse::{SseEvent, SseParser};

/// Keyring account for the plan session. Not a provider id.
pub const ACCOUNT: &str = "chatgpt-plan";
pub const PROVIDER: &str = "chatgpt";
pub const DEST: &str = "api.openai.com";
const HOST_FILE: &str = "chatgpt-plan.json";
const REFRESH_SKEW_MS: u64 = 60_000;
const WHO: &str = "ChatGPT sign-in";
/// How long a reply may go quiet: reasoning models think for minutes.
const STREAM_IDLE: Duration = Duration::from_secs(300);

static REFRESH: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    client_id: String,
    access_token: String,
    refresh_token: String,
    id_token: String,
    expires_at_ms: u64,
    scope: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// What Settings shows. Tokens never leave this module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStatus {
    pub signed_in: bool,
    pub allowed: bool,
    pub email: Option<String>,
    pub models: Vec<PlanModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanModel {
    pub slug: String,
    pub display_name: String,
}

pub fn is_model(id: &str) -> bool {
    id.starts_with("chatgpt/") && id.len() > "chatgpt/".len()
}

pub fn slug_of(id: &str) -> Option<&str> {
    id.strip_prefix("chatgpt/").filter(|s| !s.is_empty())
}

fn vault() -> Box<dyn KeyVault> {
    #[cfg(test)]
    if let Some(v) = TEST_VAULT.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Box::new(SharedVault(v));
    }
    Box::new(OsKeyVault)
}

#[cfg(test)]
static TEST_VAULT: Mutex<Option<std::sync::Arc<MemoryVault>>> = Mutex::new(None);
#[cfg(test)]
static TEST_HTTP: Mutex<Option<FakeHttp>> = Mutex::new(None);
#[cfg(test)]
static TEST_JWKS: Mutex<Option<Value>> = Mutex::new(None);
#[cfg(test)]
static TEST_STREAM: Mutex<Option<String>> = Mutex::new(None);

/// Sign in and grant `CALL_DATA` so route tests can exercise a usable plan
/// without hitting the OS keyring or OpenAI.
#[cfg(test)]
pub(crate) fn install_signed_plan_for_tests(config_dir: &Path) {
    *TEST_VAULT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(std::sync::Arc::new(MemoryVault::default()));
    save_session(&Session {
        client_id: "issued-client".into(),
        access_token: "access-fake-1".into(),
        refresh_token: "refresh-fake-1".into(),
        id_token: "id-fake".into(),
        expires_at_ms: nyx_core::now_ms() + 3_600_000,
        scope: nyx_core::chatgpt_siwc::SCOPES.into(),
        email: None,
        name: None,
    })
    .expect("save test session");
    crate::harness::grant_destination(
        config_dir,
        DEST,
        CALL_DATA,
        crate::harness::UserClick::from_click(),
    )
    .expect("grant OpenAI CALL_DATA");
}

#[cfg(test)]
struct SharedVault(std::sync::Arc<MemoryVault>);

#[cfg(test)]
impl KeyVault for SharedVault {
    fn get(&self, id: &str) -> Result<Option<zeroize::Zeroizing<String>>, String> {
        self.0.get(id)
    }
    fn set(&self, id: &str, key: &str) -> Result<(), String> {
        self.0.set(id, key)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.delete(id)
    }
}

fn load_session() -> Result<Option<Session>, String> {
    let Some(raw) = vault().get(ACCOUNT)? else {
        return Ok(None);
    };
    let session: Session = serde_json::from_str(raw.as_str()).map_err(|_| {
        "The ChatGPT plan sign-in in the keyring could not be read. Sign in again.".to_string()
    })?;
    Ok(Some(session))
}

fn save_session(session: &Session) -> Result<(), String> {
    let raw = serde_json::to_string(session).map_err(|e| e.to_string())?;
    vault().set(ACCOUNT, &raw)
}

fn host_path(config_dir: &Path) -> PathBuf {
    config_dir.join(HOST_FILE)
}

/// Host id is not a credential. Created once and reused.
pub fn host_id(config_dir: &Path) -> Result<String, String> {
    let path = host_path(config_dir);
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(id) = v
                .get("hostId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(id.to_string());
            }
        }
    }
    let id = new_host_id();
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_string(&json!({"hostId": id})).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(id)
}

pub fn signed_in() -> bool {
    load_session().ok().flatten().is_some_and(|s| {
        !s.client_id.is_empty() && s.client_id != DYNAMIC_CLIENT && scope_allows_plan(&s.scope)
    })
}

pub fn allowed(config_dir: &Path, data: &[DataClass]) -> bool {
    let ledger = ConsentLedger::load(config_dir);
    ledger.locked().is_none() && ledger.destination_grant(DEST, data).is_some()
}

pub fn usable(config_dir: &Path, data: &[DataClass]) -> bool {
    allowed(config_dir, data) && signed_in()
}

pub fn status(config_dir: &Path) -> PlanStatus {
    let session = load_session().ok().flatten();
    let signed = session
        .as_ref()
        .is_some_and(|s| scope_allows_plan(&s.scope));
    let models = if signed && allowed(config_dir, CALL_DATA) {
        list_models(config_dir).unwrap_or_default()
    } else {
        Vec::new()
    };
    PlanStatus {
        signed_in: signed,
        allowed: allowed(config_dir, CALL_DATA),
        email: session.and_then(|s| s.email),
        models,
    }
}

pub fn allow(config_dir: &Path, click: hx::UserClick) -> Result<(), String> {
    if !signed_in() {
        return Err("Sign in with ChatGPT first.".into());
    }
    hx::grant_destination(config_dir, DEST, CALL_DATA, click)?;
    Ok(())
}

/// Browser PKCE. Opens `launch` with the authorize URL, then waits on 127.0.0.1.
pub fn sign_in(
    config_dir: &Path,
    launch: &dyn Fn(&str) -> Result<(), String>,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    let (listener, redirect) = loopback::bind_path(CALLBACK_PATH)?;
    if redirect.contains("localhost") || !redirect.starts_with("http://127.0.0.1:") {
        return Err("ChatGPT sign-in must come back to 127.0.0.1.".into());
    }
    let host = host_id(config_dir)?;
    let saved = load_session()?;
    let first = saved.is_none();
    let client = saved
        .as_ref()
        .map(|s| s.client_id.clone())
        .unwrap_or_else(|| DYNAMIC_CLIENT.to_string());
    let verifier = nyx_core::pkce::pkce_verifier();
    let state = nyx_core::pkce::oauth_nonce();
    let nonce = nyx_core::pkce::oauth_nonce();
    let url = authorize_url(&client, &redirect, &state, &nonce, &verifier, &host, first);
    launch(&url)?;
    let (code, callback_client) =
        loopback::wait_hit_until(&listener, &state, WHO, wait, stop, CALLBACK_PATH)?;
    if stop() {
        return Err("ChatGPT sign-in stopped".into());
    }
    let issued = issued_client_id(
        callback_client.as_deref(),
        saved.as_ref().map(|s| s.client_id.as_str()),
        first,
    )?;
    let token = post_form(
        config_dir,
        TOKEN_URL,
        &code_form(&issued, &code, &verifier, &redirect),
    )?;
    finish_tokens(config_dir, token, &issued, &nonce, first)
}

fn finish_tokens(
    _config_dir: &Path,
    token: Value,
    issued: &str,
    nonce: &str,
    first: bool,
) -> Result<(), String> {
    let scope = token
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !scope_allows_plan(&scope) {
        return Err("ChatGPT did not grant plan access. Sign in again and allow it.".into());
    }
    let client_id = token
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != DYNAMIC_CLIENT)
        .unwrap_or(issued)
        .to_string();
    if first && client_id == DYNAMIC_CLIENT {
        return Err("Sign in with ChatGPT returned the placeholder client id.".into());
    }
    let id_token = token
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or("ChatGPT sign-in returned no ID token.")?
        .to_string();
    let jwks_uri = discovery_jwks(_config_dir)?;
    let keys = parse_jwks(&get_json(_config_dir, &jwks_uri, None)?)?;
    let claims = verify_id_token(
        &id_token,
        &keys,
        &client_id,
        nonce,
        nyx_core::now_ms() / 1000,
    )?;
    let access = token
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or("ChatGPT sign-in returned no access token.")?
        .to_string();
    let refresh = token
        .get("refresh_token")
        .and_then(Value::as_str)
        .ok_or("ChatGPT sign-in returned no refresh token.")?
        .to_string();
    let expires_in = token
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    save_session(&Session {
        client_id,
        access_token: access,
        refresh_token: refresh,
        id_token,
        expires_at_ms: nyx_core::now_ms().saturating_add(expires_in.saturating_mul(1000)),
        scope,
        email: claims
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string),
        name: claims
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// One refresh at a time. Saves the rotated refresh token.
pub fn access_token(config_dir: &Path) -> Result<String, String> {
    let _guard = REFRESH.lock().unwrap_or_else(|e| e.into_inner());
    let mut session = load_session()?.ok_or("Sign in with ChatGPT first.")?;
    if session.expires_at_ms > nyx_core::now_ms().saturating_add(REFRESH_SKEW_MS) {
        return Ok(session.access_token);
    }
    let token = post_form(
        config_dir,
        TOKEN_URL,
        &refresh_form(&session.client_id, &session.refresh_token),
    )?;
    let access = token
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or("ChatGPT plan refresh returned no access token.")?
        .to_string();
    if let Some(refresh) = token.get("refresh_token").and_then(Value::as_str) {
        session.refresh_token = refresh.to_string();
    }
    if let Some(id) = token.get("id_token").and_then(Value::as_str) {
        session.id_token = id.to_string();
    }
    let expires_in = token
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    session.access_token = access.clone();
    session.expires_at_ms = nyx_core::now_ms().saturating_add(expires_in.saturating_mul(1000));
    save_session(&session)?;
    Ok(access)
}

pub fn sign_out(config_dir: &Path) -> Result<(), String> {
    let session = load_session()?;
    if let Some(session) = session {
        if let Ok(endpoint) = discovery_revoke(config_dir) {
            let _ = post_form(
                config_dir,
                &endpoint,
                &revoke_form(&session.client_id, &session.refresh_token),
            );
        }
    }
    vault().delete(ACCOUNT)
}

pub fn list_models(config_dir: &Path) -> Result<Vec<PlanModel>, String> {
    if !usable(config_dir, CALL_DATA) {
        return Ok(Vec::new());
    }
    let token = access_token(config_dir)?;
    guard_plan(config_dir, MODELS_URL, &[])?;
    let doc = get_json(config_dir, MODELS_URL, Some(&token))?;
    Ok(parse_plan_models(&doc)
        .into_iter()
        .map(|(slug, display_name)| PlanModel { slug, display_name })
        .collect())
}

pub struct ChatGptSource {
    pub config_dir: PathBuf,
}

impl CatalogSource for ChatGptSource {
    fn kind(&self) -> SourceKind {
        SourceKind::ChatGptPlan
    }

    fn fetch(&self) -> Result<Listing, String> {
        let models = list_models(&self.config_dir)?
            .into_iter()
            .map(|m| {
                let mut meta = ModelMeta::bare(&format!("chatgpt/{}", m.slug));
                meta.prices = Prices {
                    prompt: Some(0),
                    completion: Some(0),
                    ..Prices::default()
                };
                meta.tool_calling = Some(true);
                meta.api_shape = Some("responses".into());
                meta.input_modalities = Some(vec!["text".into(), "image".into()]);
                meta.output_modalities = Some(vec!["text".into()]);
                meta
            })
            .collect();
        Ok(Listing::new(SourceKind::ChatGptPlan, models))
    }
}

pub fn stream_model(
    config_dir: &Path,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
) -> Result<TurnOutput, ClientError> {
    let slug =
        slug_of(model).ok_or_else(|| ClientError::Protocol("Not a ChatGPT plan model.".into()))?;
    if !usable(config_dir, data) {
        return Err(ClientError::Protocol(
            "Allow OpenAI in Settings before chats use your ChatGPT plan.".into(),
        ));
    }
    crate::route::free_roster::check_paid_service(config_dir, RESPONSES_URL)?;
    let token = access_token(config_dir).map_err(ClientError::Protocol)?;
    guard_plan(config_dir, RESPONSES_URL, data).map_err(ClientError::Protocol)?;
    let draft =
        crate::route::providers::openai_responses_body(slug, effort, req, true, &account(slug));
    let mut body =
        plan_responses_body(slug, draft, req.hosted_search).map_err(ClientError::Protocol)?;
    let raw = serde_json::to_string(&body).map_err(|e| ClientError::Protocol(e.to_string()))?;
    let opts = stream_opts(req.call_timeout);
    let mut resp = post_stream(opts, RESPONSES_URL, &token, &raw, cancel);
    // Reasoning sealed by an account signed in here before this one.
    let unread =
        matches!(&resp, Err(e) if e.to_string().to_ascii_lowercase().contains("encrypted"));
    if unread
        && body
            .as_object_mut()
            .is_some_and(crate::route::providers::drop_sealed_reasoning)
    {
        resp = post_stream(opts, RESPONSES_URL, &token, &body.to_string(), cancel);
    }
    let resp = resp?;
    fold_sse(resp, slug, cancel, sink)
}

fn guard_plan(config_dir: &Path, url: &str, data: &[DataClass]) -> Result<(), String> {
    if data.is_empty() {
        hx::guard_quiet(config_dir, &hx::EgressReq::new(url, &[]))
    } else {
        let outcome = hx::guard_egress(config_dir, &hx::EgressReq::new(url, data));
        if outcome.is_allow() {
            Ok(())
        } else {
            Err("Allow OpenAI in Settings before chats use your ChatGPT plan.".into())
        }
    }
}

fn agent() -> http::Agent {
    agent_with(http::Opts {
        connect: Duration::from_secs(20),
        overall: Some(Duration::from_secs(120)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

fn agent_with(opts: http::Opts) -> http::Agent {
    http::agent(opts)
}

fn discovery_jwks(config_dir: &Path) -> Result<String, String> {
    let doc = get_json(config_dir, DISCOVERY_URL, None)?;
    doc.get("jwks_uri")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .map(str::to_string)
        .ok_or_else(|| "ChatGPT sign-in discovery had no key URL.".into())
}

fn discovery_revoke(config_dir: &Path) -> Result<String, String> {
    let doc = get_json(config_dir, DISCOVERY_URL, None)?;
    doc.get("revocation_endpoint")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .map(str::to_string)
        .ok_or_else(|| "ChatGPT sign-in discovery had no revoke URL.".into())
}

fn get_json(config_dir: &Path, url: &str, bearer: Option<&str>) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(hit) = fake_get(url) {
        return hit;
    }
    hx::guard_quiet(config_dir, &hx::EgressReq::new(url, &[]))?;
    let mut call = agent()
        .get(url)
        .header("accept", "application/json")
        .header("user-agent", crate::USER_AGENT);
    if let Some(token) = bearer {
        call = call.header("authorization", &format!("Bearer {token}"));
    }
    read_answer(call.call())
}

fn post_form(config_dir: &Path, url: &str, body: &str) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(hit) = fake_post(url, body) {
        return hit;
    }
    hx::guard_quiet(config_dir, &hx::EgressReq::new(url, &[]))?;
    let call = agent()
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .header("user-agent", crate::USER_AGENT);
    read_answer(call.send_string(body))
}

/// A reply may run as long as it keeps sending; only a silence this long
/// ends it. `limit` is the caller's own cap on the whole call.
fn stream_opts(limit: Option<Duration>) -> http::Opts {
    http::Opts {
        connect: Duration::from_secs(20),
        read: Some(STREAM_IDLE),
        overall: limit,
        redirects: 0,
        public_only: true,
        ..Default::default()
    }
}

fn post_stream(
    opts: http::Opts,
    url: &str,
    token: &str,
    body: &str,
    cancel: &CancelToken,
) -> Result<Box<dyn Read + Send>, ClientError> {
    #[cfg(test)]
    if let Some(hit) = fake_stream(url, body) {
        return hit;
    }
    post_stream_with(opts, url, token, body, cancel)
}

/// Stop hangs up the socket even while the model thinks in silence, both
/// before the answer starts and while its body is read.
fn post_stream_with(
    opts: http::Opts,
    url: &str,
    token: &str,
    body: &str,
    cancel: &CancelToken,
) -> Result<Box<dyn Read + Send>, ClientError> {
    let call = agent_with(opts)
        .post(url)
        .header("content-type", "application/json")
        .header("authorization", &format!("Bearer {token}"))
        .header("accept", "text/event-stream")
        .header("user-agent", crate::USER_AGENT);
    http::with_stop(&cancel.stop_switch(), || match call.send_string(body) {
        Ok(resp) => Ok(resp.into_reader() as Box<dyn Read + Send>),
        Err(_) if cancel.is_cancelled() => Err(ClientError::Cancelled),
        Err(err) => Err(stream_error(&err)),
    })
}

fn read_answer(answer: Result<http::Response, http::Error>) -> Result<Value, String> {
    match answer {
        Ok(resp) => {
            let mut buf = Vec::new();
            resp.into_reader()
                .take(1_000_000)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            serde_json::from_slice(&buf).map_err(|e| e.to_string())
        }
        Err(http::Error::Status { code, body, .. }) => Err(plan_error_message(code, &body)
            .unwrap_or_else(|| format!("ChatGPT plan request failed ({code})."))),
        Err(err) => Err(err.to_string()),
    }
}

pub(crate) fn plan_client_error(status: u16, body: &str) -> Option<ClientError> {
    let message = plan_error_message(status, body)?;
    Some(match status {
        400 => ClientError::Protocol(message),
        401 | 403 => ClientError::Auth { status, message },
        429 => ClientError::RateLimited {
            retry_after_secs: None,
            message,
        },
        _ => ClientError::Server {
            status,
            message,
            retry_after_secs: None,
        },
    })
}

fn stream_error(err: &http::Error) -> ClientError {
    match err {
        http::Error::Status { code, body, .. } => {
            if let Some(mapped) = plan_client_error(*code, body) {
                return mapped;
            }
            let message = format!("ChatGPT plan request failed ({code}).");
            match *code {
                // Kept in words: the caller sends the turn again without it.
                400 if body.to_ascii_lowercase().contains("encrypted") => ClientError::Protocol(
                    "Your ChatGPT plan can't read this chat's encrypted reasoning.".into(),
                ),
                401 | 403 => ClientError::Auth {
                    status: *code,
                    message,
                },
                429 => ClientError::RateLimited {
                    retry_after_secs: None,
                    message,
                },
                _ => ClientError::Server {
                    status: *code,
                    message,
                    retry_after_secs: None,
                },
            }
        }
        other => ClientError::Transport(other.to_string()),
    }
}

/// Who seals this plan's reasoning: an API key's account can't read it back,
/// nor the plan a key's.
fn account(slug: &str) -> String {
    format!("chatgpt/{slug}")
}

/// `slug` is the model's own name: its sealed reasoning goes back to it alone.
fn fold_sse(
    mut reader: Box<dyn Read + Send>,
    slug: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
) -> Result<TurnOutput, ClientError> {
    let mut parser = SseParser::new();
    let mut out = TurnOutput::default();
    let mut buf = [0u8; 4096];
    let mut raw = String::new();
    // A read can end inside a character: its first bytes wait for the rest.
    let mut pending = Vec::new();
    loop {
        if cancel.is_cancelled() {
            if parser.is_complete() {
                break;
            }
            return Err(ClientError::Cancelled);
        }
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            // The reply is whole; waiting on for the close changes nothing.
            Err(_) if parser.is_complete() => break,
            Err(_) if cancel.is_cancelled() => return Err(ClientError::Cancelled),
            Err(e) => return Err(ClientError::Transport(e.to_string())),
        };
        if n == 0 {
            break;
        }
        pending.extend_from_slice(&buf[..n]);
        let chunk = crate::client::take_utf8(&mut pending);
        raw.push_str(&chunk);
        for ev in parser.push(&chunk) {
            apply_sse(ev, slug, &mut out, sink, &raw)?;
        }
    }
    for ev in parser.finish()? {
        apply_sse(ev, slug, &mut out, sink, &raw)?;
    }
    Ok(out)
}

fn apply_sse(
    ev: SseEvent,
    slug: &str,
    out: &mut TurnOutput,
    sink: &mut dyn FnMut(StreamEvent),
    raw: &str,
) -> Result<(), ClientError> {
    match ev {
        SseEvent::TextDelta(delta) => {
            out.text.push_str(&delta);
            sink(StreamEvent::TextDelta(delta));
        }
        SseEvent::ReasoningDelta(delta) => {
            out.think(&delta);
            sink(StreamEvent::ReasoningDelta(delta));
        }
        SseEvent::ReasoningItem(raw) => {
            let item = InputItem::reasoning(&raw, &account(slug));
            // A search the plan ran also comes this way, and nothing reads it back.
            out.reasoning_items
                .extend(item.filter(|i| i.reasoning_of("reasoning").is_some()));
        }
        SseEvent::FunctionCall(call) => out.calls.push(call),
        // Not the server's words, and `raw` is megabytes of an unfinished frame.
        SseEvent::Error(message) if message == crate::sse::FRAME_TOO_LARGE => {
            return Err(ClientError::Protocol(message));
        }
        SseEvent::Error(message) => {
            return Err(stream_error_code(raw)
                .and_then(|code| known_plan_error(&code))
                .unwrap_or_else(|| map_stream_client_error(&message)));
        }
        // `Hosted` is xAI's billing detail and would label the search as xAI's.
        SseEvent::Hosted(_) => {}
        ev @ (SseEvent::Completed { .. } | SseEvent::Sources(_)) => {
            crate::client::fold_events(vec![ev], sink, out)?;
        }
    }
    Ok(())
}

/// The code on the stream's first error event. The parser keeps only its
/// message, and other events can echo the prompt, so only this field counts.
fn stream_error_code(raw: &str) -> Option<String> {
    let event = raw
        .split(['\n', '\r'])
        .filter_map(|line| line.strip_prefix("data:"))
        .filter(|data| data.contains("error") || data.contains("response.failed"))
        .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
        .find(|v| {
            matches!(
                v.get("type").and_then(Value::as_str),
                Some("error" | "response.failed" | "response.error")
            )
        })?;
    ["/response/error/code", "/error/code", "/code"]
        .iter()
        .find_map(|at| event.pointer(at).and_then(Value::as_str))
        .map(str::to_string)
}

fn map_stream_client_error(message: &str) -> ClientError {
    known_plan_error(message).unwrap_or_else(|| crate::client::stream_error(message.to_string()))
}

fn known_plan_error(message: &str) -> Option<ClientError> {
    for status in [429, 503, 403, 400] {
        if let Some(mapped) = plan_client_error(status, message) {
            return Some(mapped);
        }
    }
    for code in [
        "subscription_sharing_usage_limit_exceeded",
        "subscription_sharing_usage_unavailable",
        "subscription_sharing_user_not_eligible",
        "subscription_sharing_unsupported_capability",
    ] {
        if message.contains(code) {
            let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
            let status = match code {
                "subscription_sharing_usage_limit_exceeded" => 429,
                "subscription_sharing_usage_unavailable" => 503,
                "subscription_sharing_user_not_eligible" => 403,
                _ => 400,
            };
            if let Some(mapped) = plan_client_error(status, &body) {
                return Some(mapped);
            }
        }
    }
    None
}

#[cfg(test)]
#[derive(Clone, Default)]
pub struct FakeHttp {
    pub posts: std::sync::Arc<Mutex<Vec<(String, String)>>>,
    pub refresh_delay_ms: u64,
}

#[cfg(test)]
fn fake_get(url: &str) -> Option<Result<Value, String>> {
    TEST_HTTP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?;
    if url == DISCOVERY_URL {
        return Some(Ok(json!({
            "jwks_uri": "https://auth.openai.com/jwks",
            "revocation_endpoint": "https://auth.openai.com/oauth/revoke"
        })));
    }
    if url.ends_with("/jwks") {
        return Some(
            TEST_JWKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| "no jwks".into()),
        );
    }
    if url == MODELS_URL {
        return Some(Ok(json!({"data": [
            {"slug": "gpt-plan", "display_name": "GPT Plan", "visibility": "list"},
            {"slug": "hidden", "visibility": "hide"}
        ]})));
    }
    Some(Err(format!("unexpected GET {url}")))
}

#[cfg(test)]
fn fake_post(url: &str, body: &str) -> Option<Result<Value, String>> {
    let fake = TEST_HTTP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    fake.posts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((url.to_string(), body.to_string()));
    if url == TOKEN_URL && body.contains("grant_type=refresh_token") {
        if fake.refresh_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(fake.refresh_delay_ms));
        }
        return Some(Ok(json!({
            "access_token": "access-fake-2",
            "refresh_token": "refresh-fake-2",
            "expires_in": 3600,
            "scope": nyx_core::chatgpt_siwc::SCOPES
        })));
    }
    if url.contains("/revoke") {
        return Some(Ok(json!({})));
    }
    Some(Err(format!("unexpected POST {url}")))
}

#[cfg(test)]
fn fake_stream(_url: &str, body: &str) -> Option<Result<Box<dyn Read + Send>, ClientError>> {
    TEST_HTTP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?;
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if parsed.get("store") != Some(&json!(false)) || parsed.get("stream") != Some(&json!(true)) {
        return Some(Err(ClientError::Protocol(
            "plan body was not sanitized".into(),
        )));
    }
    if body.contains("enc-other-account") {
        return Some(Err(stream_error(&http::Error::Status {
            code: 400,
            body: r#"{"error":{"message":"The encrypted content could not be verified."}}"#.into(),
            retry_after: None,
            message: "status code 400".into(),
        })));
    }
    let sse = TEST_STREAM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default();
    Some(Ok(Box::new(std::io::Cursor::new(sse.into_bytes()))))
}

#[cfg(test)]
#[path = "chatgpt_plan_tests.rs"]
mod tests;
