//! Sign in with ChatGPT for an open-source agent: dynamic client registration,
//! the loopback authorize URL, token checks, the plan Responses body, and the
//! plan error messages. No HTTP and no keyring. Tokens stay with the caller.

use base64::Engine;
use ring::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};

use crate::pkce::{form, pkce_challenge, urlencode};

/// First authorize uses this client id. The token endpoint then issues a real one.
pub const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
pub const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
pub const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
pub const ISSUER: &str = "https://auth.openai.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const MODELS_URL: &str = "https://api.openai.com/v1/models";
pub const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";
pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";
pub const CALLBACK_PATH: &str = "/auth/callback";
pub const AGENT_NAME: &str = "Nyx Agent";
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";

/// Fields the plan Responses call refuses.
pub const STRIP: &[&str] = &[
    "temperature",
    "top_p",
    "max_output_tokens",
    "previous_response_id",
    "metadata",
    "multi_agent",
    "background",
    "conversation",
    "max_tool_calls",
    "moderation",
    "prompt",
    "prompt_cache_retention",
    "safety_identifier",
    "top_logprobs",
    "truncation",
    "user",
];

/// A host id for dynamic registration. Not a credential.
pub fn new_host_id() -> String {
    let mut b = [0u8; 16];
    crate::fill_random(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// The browser URL. First sign-in sends [`DYNAMIC_CLIENT`] and the agent name.
/// A later sign-in reuses the issued client id and omits the name.
pub fn authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    verifier: &str,
    host_id: &str,
    first: bool,
) -> String {
    let challenge = pkce_challenge(verifier);
    let mut q = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("scope", SCOPES),
        ("state", state),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("nonce", nonce),
        ("resource", RESOURCE),
        ("ext_agent_host_id", host_id),
    ];
    if first {
        q.push(("agent_name_hint", AGENT_NAME));
    }
    let query = q
        .iter()
        .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{AUTHORIZE_URL}?{query}")
}

/// `http://127.0.0.1:<port>/auth/callback`. Never `localhost`.
pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK_PATH}")
}

pub fn code_form(client_id: &str, code: &str, verifier: &str, redirect_uri: &str) -> String {
    form(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", RESOURCE),
    ])
}

pub fn refresh_form(client_id: &str, refresh_token: &str) -> String {
    form(&[
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", RESOURCE),
    ])
}

pub fn revoke_form(client_id: &str, refresh_token: &str) -> String {
    form(&[
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client_id),
    ])
}

/// The callback's issued client id. A first registration must name one that is
/// not [`DYNAMIC_CLIENT`]. A returning sign-in may omit it; a different one is refused.
pub fn issued_client_id(
    callback_client: Option<&str>,
    saved: Option<&str>,
    first: bool,
) -> Result<String, String> {
    let got = callback_client.map(str::trim).filter(|s| !s.is_empty());
    if first {
        let id = got.ok_or("Sign in with ChatGPT did not return a client id.")?;
        if id == DYNAMIC_CLIENT {
            return Err("Sign in with ChatGPT returned the placeholder client id.".into());
        }
        return Ok(id.to_string());
    }
    let saved = saved
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Sign in with ChatGPT has no saved client id.")?;
    if let Some(id) = got {
        if id != saved {
            return Err("Sign in with ChatGPT returned a different client id.".into());
        }
    }
    Ok(saved.to_string())
}

pub fn scope_allows_plan(scope: &str) -> bool {
    scope.split_whitespace().any(|s| s == PLAN_SCOPE)
}

/// One RSA key from a JWKS document.
#[derive(Debug, Clone)]
pub struct Jwk {
    pub kid: String,
    pub n: Vec<u8>,
    pub e: Vec<u8>,
}

pub fn parse_jwks(doc: &Value) -> Result<Vec<Jwk>, String> {
    let keys = doc
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("The ChatGPT sign-in keys were missing.")?;
    let mut out = Vec::new();
    for key in keys {
        if key.get("kty").and_then(Value::as_str) != Some("RSA") {
            continue;
        }
        let kid = key
            .get("kid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let n = b64url(key.get("n").and_then(Value::as_str).unwrap_or(""))
            .ok_or("A ChatGPT sign-in key was unreadable.")?;
        let e = b64url(key.get("e").and_then(Value::as_str).unwrap_or(""))
            .ok_or("A ChatGPT sign-in key was unreadable.")?;
        out.push(Jwk { kid, n, e });
    }
    if out.is_empty() {
        return Err("The ChatGPT sign-in keys were missing.".into());
    }
    Ok(out)
}

/// RS256 signature, issuer, audience, expiry and nonce.
pub fn verify_id_token(
    id_token: &str,
    keys: &[Jwk],
    client_id: &str,
    nonce: &str,
    now_secs: u64,
) -> Result<Value, String> {
    let mut parts = id_token.split('.');
    let header_b = parts.next().unwrap_or("");
    let payload_b = parts.next().unwrap_or("");
    let sig_b = parts.next().unwrap_or("");
    if parts.next().is_some() || header_b.is_empty() || payload_b.is_empty() || sig_b.is_empty() {
        return Err("The ChatGPT sign-in token was unreadable.".into());
    }
    let header: Value = serde_json::from_slice(
        &b64url(header_b).ok_or("The ChatGPT sign-in token was unreadable.")?,
    )
    .map_err(|_| "The ChatGPT sign-in token was unreadable.")?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("The ChatGPT sign-in token used an unexpected signature.".into());
    }
    let kid = header.get("kid").and_then(Value::as_str).unwrap_or("");
    let key = keys
        .iter()
        .find(|k| kid.is_empty() || k.kid == kid)
        .ok_or("The ChatGPT sign-in token used an unknown key.")?;
    let sig = b64url(sig_b).ok_or("The ChatGPT sign-in token was unreadable.")?;
    let signed = format!("{header_b}.{payload_b}");
    RsaPublicKeyComponents {
        n: &key.n,
        e: &key.e,
    }
    .verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &sig)
    .map_err(|_| "The ChatGPT sign-in token signature did not match.")?;
    let payload: Value = serde_json::from_slice(
        &b64url(payload_b).ok_or("The ChatGPT sign-in token was unreadable.")?,
    )
    .map_err(|_| "The ChatGPT sign-in token was unreadable.")?;
    if payload.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err("The ChatGPT sign-in token came from the wrong issuer.".into());
    }
    let aud_ok = match payload.get("aud") {
        Some(Value::String(s)) => s == client_id,
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err("The ChatGPT sign-in token was issued for someone else.".into());
    }
    let exp = payload.get("exp").and_then(Value::as_u64).unwrap_or(0);
    if exp <= now_secs {
        return Err("The ChatGPT sign-in token had expired.".into());
    }
    if payload.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err("The ChatGPT sign-in nonce did not match.".into());
    }
    Ok(payload)
}

/// Plan models the listing marks `visibility: list`. Show `display_name`, send `slug`.
pub fn parse_plan_models(doc: &Value) -> Vec<(String, String)> {
    let rows = doc
        .get("models")
        .or_else(|| doc.get("data"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in rows {
        if row.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        let slug = row
            .get("slug")
            .or_else(|| row.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(slug) = slug else { continue };
        let name = row
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug);
        out.push((slug.to_string(), name.to_string()));
    }
    out
}

/// Build the plan Responses body: `store: false`, `stream: true`, history in
/// `input`, system text in `instructions`, stripped fields gone.
pub fn plan_responses_body(slug: &str, mut body: Value, web_search: bool) -> Result<Value, String> {
    let obj = body
        .as_object_mut()
        .ok_or("The ChatGPT plan request was not an object.")?;
    for key in STRIP {
        obj.remove(*key);
    }
    let mut instructions = obj
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let input = obj
        .get("input")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut kept = Vec::new();
    for item in input {
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message");
        if kind == "message" && role == "system" {
            let text = item_text(&item);
            if !text.is_empty() {
                if !instructions.is_empty() {
                    instructions.push('\n');
                }
                instructions.push_str(&text);
            }
            continue;
        }
        kept.push(item);
    }
    let mut tools = obj
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    tools.retain(|t| t.get("type").and_then(Value::as_str) == Some("function"));
    if web_search {
        tools.push(json!({"type": "web_search"}));
    }
    obj.insert("model".into(), json!(slug));
    obj.insert("store".into(), json!(false));
    obj.insert("stream".into(), json!(true));
    obj.insert("input".into(), Value::Array(kept));
    obj.insert("tools".into(), Value::Array(tools));
    if instructions.is_empty() {
        obj.remove("instructions");
    } else {
        obj.insert("instructions".into(), json!(instructions));
    }
    Ok(body)
}

fn item_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// A clear line for a plan error. `None` when the code is not a plan code.
pub fn plan_error_message(status: u16, body: &str) -> Option<String> {
    let code = error_code(body);
    let msg = match (status, code.as_str()) {
        (429, "subscription_sharing_usage_limit_exceeded") => {
            "Your ChatGPT plan hit its usage limit. Check usage, then try again."
        }
        (503, "subscription_sharing_usage_unavailable") => {
            "ChatGPT plan usage is unavailable right now. Try again later."
        }
        (403, "subscription_sharing_user_not_eligible") => {
            "This ChatGPT account can't use the plan with Nyx. A Plus or Pro plan is required."
        }
        (400, "subscription_sharing_unsupported_capability") => {
            "This ChatGPT plan can't run that request."
        }
        _ => return None,
    };
    Some(msg.to_string())
}

fn error_code(body: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return String::new();
    };
    v.pointer("/error/code")
        .or_else(|| v.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn b64url(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};

    #[test]
    fn first_authorize_registers_and_later_reuses_the_issued_client() {
        let first = authorize_url(
            DYNAMIC_CLIENT,
            "http://127.0.0.1:9/auth/callback",
            "st",
            "nn",
            "verifier-value-that-is-long-enough-for-pkce-xx",
            "urn:uuid:00000000-0000-4000-8000-000000000001",
            true,
        );
        assert!(first.starts_with(AUTHORIZE_URL));
        assert!(first.contains("client_id=dynamic_agent_client"));
        assert!(first.contains("agent_name_hint=Nyx%20Agent"));
        assert!(first.contains("ext_agent_host_id="));
        assert!(first.contains("code_challenge_method=S256"));
        assert!(first.contains("chatgpt.tokens.use.direct"));
        assert!(first.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fauth%2Fcallback"));
        assert!(!first.contains("localhost"));
        let later = authorize_url(
            "issued-client",
            "http://127.0.0.1:9/auth/callback",
            "st",
            "nn",
            "verifier-value-that-is-long-enough-for-pkce-xx",
            "urn:uuid:00000000-0000-4000-8000-000000000001",
            false,
        );
        assert!(later.contains("client_id=issued-client"));
        assert!(!later.contains("agent_name_hint"));
        assert!(!later.contains("dynamic_agent_client"));
    }

    #[test]
    fn callback_client_id_rules() {
        assert_eq!(
            issued_client_id(Some("issued-client"), None, true).unwrap(),
            "issued-client"
        );
        assert!(issued_client_id(Some(DYNAMIC_CLIENT), None, true).is_err());
        assert!(issued_client_id(None, None, true).is_err());
        assert_eq!(
            issued_client_id(None, Some("issued-client"), false).unwrap(),
            "issued-client"
        );
        assert!(issued_client_id(Some("other"), Some("issued-client"), false).is_err());
    }

    #[test]
    fn plan_scope_must_be_granted() {
        assert!(scope_allows_plan(
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
        ));
        assert!(!scope_allows_plan("openid profile email"));
    }

    #[test]
    fn id_token_checks_signature_issuer_audience_expiry_and_nonce() {
        let rng = SystemRandom::new();
        let pkcs8 = base64::engine::general_purpose::STANDARD
            .decode(TEST_PKCS8)
            .unwrap();
        let pair = RsaKeyPair::from_pkcs8(&pkcs8).unwrap();
        let token = sign_token(&pair, &rng, "issued-client", "nn", 2_000_000_000);
        let jwk = test_jwk();
        let keys = std::slice::from_ref(&jwk);
        let payload = verify_id_token(&token, keys, "issued-client", "nn", 1_700_000_000).unwrap();
        assert_eq!(payload["aud"], "issued-client");
        assert!(verify_id_token(&token, keys, "other", "nn", 1_700_000_000).is_err());
        assert!(verify_id_token(&token, keys, "issued-client", "nope", 1_700_000_000).is_err());
        assert!(verify_id_token(&token, keys, "issued-client", "nn", 2_000_000_001).is_err());
    }

    /// Test-only RSA key. Not a credential.
    const TEST_PKCS8: &str = "MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCbErd0Lx1/xjDJwhJIwDpA7pPqCBqQHG7VboqcAZrIin+bIwofK81x9Oj+CPGfpAtcEgs5MUwJabZf9WykJ+jYENXI/MsYw6boiKxt9zlPuxqxpVIZioXvrv093Togu5ROB/0PKm6HcnSB2ApyvPE0+u+Ms/g4K/hCNimm8ecRjonGsKc0JzXVn+BWZ/vf1xlTZcd7es1WuDV2GRswYVirPZLrNn/yYFwiSjgsL1/duPEMQ2hzJngwOs7c2hHRQ9BP9K1MMsBQmZXGC2f6X4swAkTeU5fRm8CMfQI8YrDOYeFJaDabRHIu9ke8/bREyv6uEj/4pjdqemEQV4hbBmVvAgMBAAECggEAA0LikAiuvaM85m6tmFFPgTW/tn6tsMcwTU51q7Aj1wf2oWM4wv66HGyWM9Hwqn39ig7FFqfiz1JQGdoyiv5d4BMtrLUkwBYT819ur5PNgZbsXy7VKiDm1TKLF+JBPE+MtUwSC6b+hKN+L+GLwrTBUTYzWy0631MbLoxn1fTP3fWuAU+JuPMjP2jashvCQsajXrLfj09QjRN/FKBYMmtlTyahwpDvNjdW8OW00Opc6Z3JyGsu/klqsPxRW9uS2DVtAtfxhtO2nMoeE+TBhperZNMRChb7PVIokXqu7at2s0/hXxoW9iLaEIWIXYKlomRJk6TDlDuV/rZWFDm2SaRZmQKBgQDRPdgRxD7yeTj/3kKJZPId+9ZmGlLuVsRJ+kCnjrRPTrd5BCJYyVExsJyxt2hTuCDIi+vpqm5Ar43vUPOlWOyJTs00bCwLjhtbqiEQP2i342V5MuYahFp6n7oNvcTp+M0JhdjNnX7jb6tRtzceS9h2d7A4qDAGxLOA5upfK/BJ9wKBgQC9ugnJwYOTl2gbGPlJRT61PDYVsrfwA+VnMbKtIXJ52UTUmHRQbauCHDM/qBnjVvayjLB4ZFLeh/gQhJ4Cg/N0EYSaZwDrC+5Igxfnr4PoNNMZErnHATFxqVUzT98T5/RfGUaRaNVWz8uTS1Us81FJFZP2GmQsHSKeLpqfjCWiSQKBgG0bsJXjHWfW6nAR9+QpLU+RSMVJKMF7oTNqOVimQ0OvqmCCVV6y65HbpHnPR6mQNBgfTk80PfWhFYQbVFF+Qyl+W+bgGT+VRJLR7hfI2NQ60WkXr4FYTs3uiFguAoZ25IP4tYrSe54hVtZvkWBM8H0mAFAq85Az9d5biw9BnDUVAoGAamX3cUbt1ApX3sJtorKLjTW8GwUD9D0rHGkZi9AzE7RNzm/E4wnt4eSQtQU/p2ewp8cQfCO++X8FFbZZqo13LUNZuwFC2Y3yToX+FPcwITvmmqwOtVSs9tIArur+7nnpaJ+THJ7O7YVQ5ESd+rxlfHf2Z1C7lqWsMUtveUQuIskCgYAXAZ0E7VckSkGjaIIgVCV0pMTL0zrv2NJnfo/OXz9IgCwGh/GKm+UAdkbyi4//9rNOVqstkTmjwcnpW7RB5aa0pD98HdgvIgscmpKb0HGS4k3HOmTIM1kZFwgIY1CxUNRO2zzc+dPJNMBbUXnlmTOKLh9oFA8qEYRBHh81SUpj2w==";

    #[test]
    fn plan_body_strips_fields_and_moves_system_text() {
        let body = json!({
            "model": "ignored",
            "temperature": 0.2,
            "top_p": 1,
            "max_output_tokens": 10,
            "previous_response_id": "resp_1",
            "metadata": {"a": 1},
            "multi_agent": true,
            "input": [
                {"type": "message", "role": "system", "content": "Be brief."},
                {"type": "message", "role": "user", "content": "Hi"}
            ],
            "tools": [
                {"type": "function", "name": "read_file", "parameters": {"type": "object"}},
                {"type": "web_search"}
            ]
        });
        let out = plan_responses_body("gpt-plan", body, true).unwrap();
        assert_eq!(out["store"], false);
        assert_eq!(out["stream"], true);
        assert_eq!(out["model"], "gpt-plan");
        assert_eq!(out["instructions"], "Be brief.");
        assert_eq!(out["input"].as_array().unwrap().len(), 1);
        assert_eq!(out["input"][0]["role"], "user");
        for key in STRIP {
            assert!(out.get(key).is_none(), "{key}");
        }
        let tools = out["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[1]["type"], "web_search");
    }

    #[test]
    fn plan_errors_map_to_plain_lines() {
        let body = |code: &str| format!(r#"{{"error":{{"code":"{code}"}}}}"#);
        assert!(
            plan_error_message(429, &body("subscription_sharing_usage_limit_exceeded"))
                .unwrap()
                .contains("usage limit")
        );
        assert!(
            plan_error_message(503, &body("subscription_sharing_usage_unavailable"))
                .unwrap()
                .contains("unavailable")
        );
        assert!(
            plan_error_message(403, &body("subscription_sharing_user_not_eligible"))
                .unwrap()
                .contains("Plus or Pro")
        );
        assert!(
            plan_error_message(400, &body("subscription_sharing_unsupported_capability"))
                .unwrap()
                .contains("can't run")
        );
        assert!(plan_error_message(500, &body("other")).is_none());
    }

    #[test]
    fn models_keep_listed_rows_and_prefer_the_slug() {
        let doc = json!({"data": [
            {"slug": "gpt-plan", "display_name": "GPT Plan", "visibility": "list"},
            {"slug": "hidden", "display_name": "Hidden", "visibility": "hide"}
        ]});
        assert_eq!(
            parse_plan_models(&doc),
            vec![("gpt-plan".into(), "GPT Plan".into())]
        );
    }

    #[test]
    fn models_key_lists_siwc_rows_the_same_as_data() {
        let listed = json!({"slug": "gpt-plan", "display_name": "GPT Plan", "visibility": "list"});
        let hidden = json!({"slug": "hidden", "display_name": "Hidden", "visibility": "hide"});
        let from_models = json!({"models": [listed.clone(), hidden.clone()]});
        let from_data = json!({"data": [listed, hidden]});
        let want = vec![("gpt-plan".into(), "GPT Plan".into())];
        assert_eq!(parse_plan_models(&from_models), want);
        assert_eq!(parse_plan_models(&from_data), want);
        // `models` wins when both keys are present.
        let both = json!({
            "models": [{"slug": "from-models", "display_name": "Models", "visibility": "list"}],
            "data": [{"slug": "from-data", "display_name": "Data", "visibility": "list"}]
        });
        assert_eq!(
            parse_plan_models(&both),
            vec![("from-models".into(), "Models".into())]
        );
    }

    fn sign_token(
        pair: &RsaKeyPair,
        rng: &SystemRandom,
        aud: &str,
        nonce: &str,
        exp: u64,
    ) -> String {
        let header = b64(br#"{"alg":"RS256","kid":"k1"}"#);
        let payload = b64(format!(
            r#"{{"iss":"{ISSUER}","aud":"{aud}","exp":{exp},"nonce":"{nonce}"}}"#
        )
        .as_bytes());
        let signed = format!("{header}.{payload}");
        let mut sig = vec![0u8; pair.public().modulus_len()];
        pair.sign(&RSA_PKCS1_SHA256, rng, signed.as_bytes(), &mut sig)
            .unwrap();
        format!("{signed}.{}", b64(&sig))
    }

    fn test_jwk() -> Jwk {
        Jwk {
            kid: "k1".into(),
            n: vec![
                0x9b, 0x12, 0xb7, 0x74, 0x2f, 0x1d, 0x7f, 0xc6, 0x30, 0xc9, 0xc2, 0x12, 0x48, 0xc0,
                0x3a, 0x40, 0xee, 0x93, 0xea, 0x08, 0x1a, 0x90, 0x1c, 0x6e, 0xd5, 0x6e, 0x8a, 0x9c,
                0x01, 0x9a, 0xc8, 0x8a, 0x7f, 0x9b, 0x23, 0x0a, 0x1f, 0x2b, 0xcd, 0x71, 0xf4, 0xe8,
                0xfe, 0x08, 0xf1, 0x9f, 0xa4, 0x0b, 0x5c, 0x12, 0x0b, 0x39, 0x31, 0x4c, 0x09, 0x69,
                0xb6, 0x5f, 0xf5, 0x6c, 0xa4, 0x27, 0xe8, 0xd8, 0x10, 0xd5, 0xc8, 0xfc, 0xcb, 0x18,
                0xc3, 0xa6, 0xe8, 0x88, 0xac, 0x6d, 0xf7, 0x39, 0x4f, 0xbb, 0x1a, 0xb1, 0xa5, 0x52,
                0x19, 0x8a, 0x85, 0xef, 0xae, 0xfd, 0x3d, 0xdd, 0x3a, 0x20, 0xbb, 0x94, 0x4e, 0x07,
                0xfd, 0x0f, 0x2a, 0x6e, 0x87, 0x72, 0x74, 0x81, 0xd8, 0x0a, 0x72, 0xbc, 0xf1, 0x34,
                0xfa, 0xef, 0x8c, 0xb3, 0xf8, 0x38, 0x2b, 0xf8, 0x42, 0x36, 0x29, 0xa6, 0xf1, 0xe7,
                0x11, 0x8e, 0x89, 0xc6, 0xb0, 0xa7, 0x34, 0x27, 0x35, 0xd5, 0x9f, 0xe0, 0x56, 0x67,
                0xfb, 0xdf, 0xd7, 0x19, 0x53, 0x65, 0xc7, 0x7b, 0x7a, 0xcd, 0x56, 0xb8, 0x35, 0x76,
                0x19, 0x1b, 0x30, 0x61, 0x58, 0xab, 0x3d, 0x92, 0xeb, 0x36, 0x7f, 0xf2, 0x60, 0x5c,
                0x22, 0x4a, 0x38, 0x2c, 0x2f, 0x5f, 0xdd, 0xb8, 0xf1, 0x0c, 0x43, 0x68, 0x73, 0x26,
                0x78, 0x30, 0x3a, 0xce, 0xdc, 0xda, 0x11, 0xd1, 0x43, 0xd0, 0x4f, 0xf4, 0xad, 0x4c,
                0x32, 0xc0, 0x50, 0x99, 0x95, 0xc6, 0x0b, 0x67, 0xfa, 0x5f, 0x8b, 0x30, 0x02, 0x44,
                0xde, 0x53, 0x97, 0xd1, 0x9b, 0xc0, 0x8c, 0x7d, 0x02, 0x3c, 0x62, 0xb0, 0xce, 0x61,
                0xe1, 0x49, 0x68, 0x36, 0x9b, 0x44, 0x72, 0x2e, 0xf6, 0x47, 0xbc, 0xfd, 0xb4, 0x44,
                0xca, 0xfe, 0xae, 0x12, 0x3f, 0xf8, 0xa6, 0x37, 0x6a, 0x7a, 0x61, 0x10, 0x57, 0x88,
                0x5b, 0x06, 0x65, 0x6f,
            ],
            e: vec![0x01, 0x00, 0x01],
        }
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }
}
