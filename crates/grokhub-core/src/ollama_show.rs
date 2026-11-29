//! Ollama `/api/show` context probe. When an Ollama HTTP server is up, the
//! effective `num_ctx` (Modelfile override, else GGUF training max) feeds the
//! local route's context cap. Clean-room (Hermes `agent_init_ollama` /
//! `query_ollama_num_ctx` shape only).

/// Default loopback root when `OLLAMA_HOST` is unset.
pub const DEFAULT_ROOT: &str = "http://127.0.0.1:11434";

/// Root URL: `OLLAMA_HOST` when set, else [`DEFAULT_ROOT`]. Trailing slash trimmed.
pub fn root_from_env(ollama_host: Option<&str>) -> String {
    match ollama_host.map(str::trim).filter(|s| !s.is_empty()) {
        Some(host) if host.contains("://") => host.trim_end_matches('/').to_string(),
        Some(host) => format!("http://{}", host.trim_end_matches('/')),
        None => DEFAULT_ROOT.into(),
    }
}

pub fn tags_url(root: &str) -> String {
    format!("{}/api/tags", root.trim_end_matches('/'))
}

pub fn version_url(root: &str) -> String {
    format!("{}/api/version", root.trim_end_matches('/'))
}

pub fn show_url(root: &str) -> String {
    format!("{}/api/show", root.trim_end_matches('/'))
}

/// POST body for `/api/show`.
pub fn show_body(name: &str) -> String {
    serde_json::json!({ "name": name.trim() }).to_string()
}

/// True when a `/api/tags` or `/api/version` body looks like Ollama answered.
pub fn looks_like_ollama(body: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    v.get("models").and_then(|m| m.as_array()).is_some()
        || v.get("version").and_then(|m| m.as_str()).is_some()
}

/// Model names from a `/api/tags` body, in list order.
pub fn parse_tags(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    v.get("models")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| {
            m.get("name")
                .or_else(|| m.get("model"))
                .and_then(|n| n.as_str())
                .map(str::to_string)
        })
        .collect()
}

/// Context length from an `/api/show` payload.
///
/// `parameters.num_ctx` is the runtime window (Modelfile); `model_info.*.context_length`
/// is the GGUF training max. Local users control `num_ctx`, so prefer it unless
/// `gguf_first` is set (hosted operators may cap `num_ctx` arbitrarily).
pub fn show_context(body: &str, gguf_first: bool) -> Option<u64> {
    let Ok(data) = serde_json::from_str::<serde_json::Value>(body) else {
        return None;
    };
    let num_ctx = || num_ctx_from_parameters(&data);
    let gguf = || gguf_context_length(&data);
    if gguf_first {
        gguf().or_else(num_ctx)
    } else {
        num_ctx().or_else(gguf)
    }
}

fn num_ctx_from_parameters(data: &serde_json::Value) -> Option<u64> {
    let params = data.get("parameters")?.as_str()?;
    for line in params.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts.contains(&"num_ctx") {
            if let Ok(n) = parts.last()?.parse::<u64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn gguf_context_length(data: &serde_json::Value) -> Option<u64> {
    let info = data.get("model_info")?.as_object()?;
    info.iter()
        .filter(|(k, _)| k.contains("context_length"))
        .filter_map(|(_, v)| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f as u64))
                .filter(|n| *n > 0)
        })
        .next()
}

/// Cap a probed window to an optional config ceiling (never raise above GGUF max
/// when the operator set a smaller budget).
pub fn capped(detected: u64, ceiling: Option<u64>) -> u64 {
    match ceiling {
        Some(c) if c > 0 && detected > c => c,
        _ => detected,
    }
}

/// Training-max context from `/api/show` (GGUF first, else Modelfile `num_ctx`).
pub fn show_model_max(body: &str) -> Option<u64> {
    show_context(body, true)
}

/// Round a token need up to the next multiple of 1024 (Aider-style headroom).
pub fn round_up_ctx(tokens: u64) -> u64 {
    const STEP: u64 = 1024;
    if tokens == 0 {
        return 0;
    }
    tokens.div_ceil(STEP) * STEP
}

/// Per-request `options.num_ctx`: prompt + reply budget, rounded up, never
/// below the live effective window, never above the model training max or an
/// optional user ceiling.
pub fn request_num_ctx(
    prompt_tokens: u64,
    reply_budget: u64,
    effective: u64,
    model_max: u64,
    ceiling: Option<u64>,
) -> u64 {
    let need = prompt_tokens.saturating_add(reply_budget);
    let mut n = round_up_ctx(need).max(effective);
    if model_max > 0 {
        n = n.min(model_max);
    }
    if let Some(c) = ceiling.filter(|&c| c > 0) {
        n = n.min(c);
    }
    n
}

/// True when `base` is this machine's Ollama HTTP root (or its `/v1` OpenAI
/// path). Matches `OLLAMA_HOST` when set, else loopback `:11434`.
pub fn is_ollama_base(base: &str, ollama_host: Option<&str>) -> bool {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return false;
    }
    let root = root_from_env(ollama_host);
    let root = root.trim_end_matches('/');
    if base == root || base == format!("{root}/v1") {
        return true;
    }
    let hostport = base
        .strip_prefix("http://")
        .or_else(|| base.strip_prefix("https://"))
        .unwrap_or(base);
    let hostport = hostport.split('/').next().unwrap_or("");
    hostport.ends_with(":11434")
}

/// Set `options.num_ctx` on an Ollama chat/generate (or OpenAI-compat) body.
pub fn set_options_num_ctx(body: &mut serde_json::Value, num_ctx: u64) {
    if num_ctx == 0 {
        return;
    }
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    match obj.get_mut("options") {
        Some(opts) => {
            if let Some(map) = opts.as_object_mut() {
                map.insert("num_ctx".into(), serde_json::json!(num_ctx));
            } else {
                *opts = serde_json::json!({ "num_ctx": num_ctx });
            }
        }
        None => {
            obj.insert("options".into(), serde_json::json!({ "num_ctx": num_ctx }));
        }
    }
}

/// When `base` is Ollama, write `options.num_ctx` from [`request_num_ctx`].
/// Non-Ollama bases leave `body` unchanged.
pub fn apply_request_num_ctx(
    base: &str,
    ollama_host: Option<&str>,
    body: &mut serde_json::Value,
    prompt_tokens: u64,
    reply_budget: u64,
    effective: u64,
    model_max: u64,
    ceiling: Option<u64>,
) -> Option<u64> {
    if !is_ollama_base(base, ollama_host) {
        return None;
    }
    let n = request_num_ctx(prompt_tokens, reply_budget, effective, model_max, ceiling);
    set_options_num_ctx(body, n);
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_from_env_accepts_host_or_url() {
        assert_eq!(root_from_env(None), DEFAULT_ROOT);
        assert_eq!(
            root_from_env(Some("192.168.1.10:11434")),
            "http://192.168.1.10:11434"
        );
        assert_eq!(
            root_from_env(Some("http://ollama.local:11434/")),
            "http://ollama.local:11434"
        );
    }

    #[test]
    fn tags_and_version_mark_ollama() {
        assert!(looks_like_ollama(
            r#"{"models":[{"name":"llama3:latest"}]}"#
        ));
        assert!(looks_like_ollama(r#"{"version":"0.6.0"}"#));
        assert!(!looks_like_ollama(r#"{"ok":true}"#));
        assert_eq!(
            parse_tags(r#"{"models":[{"name":"gemma4:e4b"},{"model":"qwen:7b"}]}"#),
            ["gemma4:e4b", "qwen:7b"]
        );
    }

    #[test]
    fn show_prefers_num_ctx_then_gguf() {
        let body = r#"{
          "parameters": "num_ctx 8192\nstop \"<|eot|>\"",
          "model_info": {"llama.context_length": 131072}
        }"#;
        assert_eq!(show_context(body, false), Some(8192));
        assert_eq!(show_context(body, true), Some(131072));
        let gguf_only = r#"{"model_info":{"gemma3.context_length":32768}}"#;
        assert_eq!(show_context(gguf_only, false), Some(32768));
        assert_eq!(capped(131072, Some(8192)), 8192);
        assert_eq!(capped(4096, Some(8192)), 4096);
    }

    #[test]
    fn show_body_names_the_model() {
        assert_eq!(show_body(" gemma4:e4b "), r#"{"name":"gemma4:e4b"}"#);
    }

    #[test]
    fn request_num_ctx_rounds_up_and_clamps() {
        // 10k prompt + 2k reply → 12000 → next 1024 boundary is 12288.
        assert!(request_num_ctx(10_000, 2_000, 4_096, 131_072, None) >= 12_288);
        assert_eq!(request_num_ctx(10_000, 2_000, 4_096, 131_072, None), 12_288);
        // Model training max wins over the rounded need.
        assert_eq!(request_num_ctx(10_000, 2_000, 4_096, 8_192, None), 8_192);
        // Never below the live effective window.
        assert_eq!(request_num_ctx(1_000, 512, 16_384, 131_072, None), 16_384);
        // User ceiling clamps too.
        assert_eq!(
            request_num_ctx(10_000, 2_000, 4_096, 131_072, Some(8_192)),
            8_192
        );
    }

    #[test]
    fn is_ollama_base_matches_root_and_port() {
        assert!(is_ollama_base("http://127.0.0.1:11434", None));
        assert!(is_ollama_base("http://127.0.0.1:11434/v1", None));
        assert!(is_ollama_base(
            "http://192.168.1.10:11434",
            Some("192.168.1.10:11434")
        ));
        assert!(!is_ollama_base("http://127.0.0.1:8080", None));
        assert!(!is_ollama_base("http://127.0.0.1:9090", None));
    }

    #[test]
    fn set_options_num_ctx_writes_options_object() {
        let mut body = serde_json::json!({"model": "gemma4:e4b", "messages": []});
        set_options_num_ctx(&mut body, 12_288);
        assert_eq!(body["options"]["num_ctx"], 12_288);
        set_options_num_ctx(&mut body, 8_192);
        assert_eq!(body["options"]["num_ctx"], 8_192);
        assert_eq!(body["model"], "gemma4:e4b");
    }
}
