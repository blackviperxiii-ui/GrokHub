//! Time-capped triage for a turn the rules could not place.
//!
//! [`classify`](super::light_start::classify) flags a long message it cannot
//! sort as `ambiguous`. When the lightest model is already warm and idle, one
//! tiny question to it (a one-word label, 4 tokens, thinking off) may place
//! the turn better. The answer only ever replaces the classifier's class when
//! it comes back in time and names a label exactly; a timeout, an error, an
//! empty or any other reply leaves the classifier's result untouched, so the
//! turn starts exactly as it would have without triage. Triage never loads,
//! swaps or waits for a model, and it never runs on a picture.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use super::light_start::TaskClass;
use super::task_profile::{self, Domain, Level};
use super::{local_sidecar, local_spec, local_swap};

/// Hard ceiling on the time triage may add to a turn, connect to last byte.
pub const CAP: Duration = Duration::from_millis(1_500);
/// Longest slice of the message the model reads.
const MAX_CHARS: usize = 600;

const LABELS: &[(&str, TaskClass)] = &[
    ("casual", TaskClass::Casual),
    ("quick", TaskClass::QuickQa),
    ("summarize", TaskClass::Summarize),
    ("coding", TaskClass::Coding),
    ("reasoning", TaskClass::HardReasoning),
    ("general", TaskClass::General),
];

/// The question: one word out of [`LABELS`].
pub fn prompt(text: &str) -> String {
    let slice: String = text.trim().chars().take(MAX_CHARS).collect();
    format!(
        "Sort this message into one word: casual (small talk), quick (one short factual \
         question), summarize (summarize, rewrite, translate), coding (code or debugging), \
         reasoning (a plan, math or hard logic), general (anything else). Reply with the \
         word only.\n\nMessage:\n{slice}"
    )
}

/// The label a reply names: its first word, exactly one of [`LABELS`]
/// (case and trailing punctuation aside). Anything else is `None`.
pub fn parse(reply: &str) -> Option<TaskClass> {
    let word: String = reply
        .trim()
        .trim_start_matches(|c: char| !c.is_alphabetic())
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .to_lowercase();
    LABELS.iter().find(|(l, _)| *l == word).map(|(_, c)| *c)
}

/// Run `ask` on its own thread and wait at most `cap` for a label. A slow or
/// failing `ask`, or one that names no label, gives `None`; the thread is left
/// to end on its own.
pub fn run<F>(cap: Duration, ask: F) -> Option<TaskClass>
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ask());
    });
    rx.recv_timeout(cap).ok()?.ok().as_deref().and_then(parse)
}

fn ask_server(base_url: &str, token: &str, prompt: &str, cap: Duration) -> Result<String, String> {
    ask_server_for(base_url, token, prompt, cap, 4)
}

fn ask_server_for(
    base_url: &str,
    token: &str,
    prompt: &str,
    cap: Duration,
    max_tokens: u32,
) -> Result<String, String> {
    let mut body = serde_json::json!({
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "stream": false,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    let small = super::local_pool::takes(token, prompt);
    super::local_pool::aim(token, &mut body, small);
    if !small && let Some(id) = super::local_kv::side_slot(token, true) {
        body["id_slot"] = serde_json::json!(id);
    }
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_millis(300),
        read: Some(cap),
        overall: Some(cap),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let text = agent
        .post(&format!("{base_url}/v1/chat/completions"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .map_err(|e| format!("triage request failed: {e}"))
        .and_then(super::local_http::reject_redirect)?
        .into_string()
        .map_err(|e| format!("triage reply: {e}"))?;
    local_spec::reply_text(&text).ok_or_else(|| "triage reply was empty".into())
}

/// Place `text` with the warm lightest model, or `None`: no server is up and
/// idle, the warm model is not the lightest on disk, or the answer was late or
/// unusable.
pub fn triage(config_dir: &Path, text: &str) -> Option<TaskClass> {
    let (base_url, token, model) = local_sidecar::idle_endpoint()?;
    if !local_sidecar::pooled(&token) {
        let run_mb = local_swap::catalog_for(&model)?.run_mb;
        let lightest = local_sidecar::on_disk(config_dir)
            .iter()
            .map(|(m, _)| m.run_mb)
            .min()?;
        if run_mb > lightest {
            return None;
        }
    }
    let prompt = prompt(text);
    run(CAP, move || ask_server(&base_url, &token, &prompt, CAP))
}

// ---------------------------------------------------------------- task profile

/// Hard ceiling on triage for a [`super::task_profile::TaskProfile`].
pub const PROFILE_CAP: Duration = Duration::from_millis(300);

/// The question for a task profile: a domain and a level.
pub fn profile_prompt(text: &str) -> String {
    let slice: String = text.trim().chars().take(MAX_CHARS).collect();
    format!(
        "Classify the message with two words.\nFirst word: chat, writing, agentic (uses tools, \
         files, apps or the web), code, reasoning, document.\nSecond word: light, standard, \
         heavy.\nReply with only those two words.\n\nMessage:\n{slice}"
    )
}

/// The domain and level a reply names in its first two words.
pub fn parse_profile(reply: &str) -> Option<(Domain, Level)> {
    let lower = reply.to_lowercase();
    let mut words = lower
        .split(|c: char| !(c.is_alphabetic() || c == '_'))
        .filter(|w| !w.is_empty());
    let domain = match words.next()? {
        "document" => Domain::LongContext,
        w => task_profile::parse_domain(w)?,
    };
    let level = task_profile::parse_level(words.next()?)?;
    Some((domain, level))
}

/// [`run`] for a task profile.
pub fn run_profile<F>(cap: Duration, ask: F) -> Option<(Domain, Level)>
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ask());
    });
    rx.recv_timeout(cap)
        .ok()?
        .ok()
        .as_deref()
        .and_then(parse_profile)
}

/// Place a message of any length with whatever local model is warm and idle.
pub fn triage_profile(text: &str) -> Option<(Domain, Level)> {
    let (base_url, token, _) = local_sidecar::idle_endpoint()?;
    profile_at(base_url, token, text, PROFILE_CAP)
}

fn profile_at(
    base_url: String,
    token: String,
    text: &str,
    cap: Duration,
) -> Option<(Domain, Level)> {
    let prompt = profile_prompt(text);
    run_profile(cap, move || {
        ask_server_for(&base_url, &token, &prompt, cap, 8)
    })
}

#[cfg(test)]
#[path = "local_triage_tests.rs"]
mod tests;
