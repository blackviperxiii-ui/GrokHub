//! Stop a local reply that is stuck repeating, and the sampling limits sent
//! with every on-device chat.
//!
//! The stream guard runs on tokens as they arrive (one llama-server delta,
//! or each copy when a delta is the same symbol over and over). A normal
//! sentence never reaches the limit. Code, tables and lists repeat by
//! nature, so they get far higher limits.
//!
//! A chat turn samples with the values its model family's card recommends.
//! A model of no known family, and the app's own plain calls, get
//! `repetition_penalty` (and llama-server's `repeat_penalty`) chosen from
//! the model file name.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use nyx_core::local_facts::routing::{self, Domain, ExecutionProfile, Sampling};
use nyx_core::local_starter::estimate;
use serde_json::{json, Value};

/// Consecutive copies of one token that end the reply. The copy that
/// reaches this count is kept. The next one is dropped.
pub const SAME_TOKEN_LIMIT: usize = 32;

/// Tokens in a short phrase. A phrase whose tokens are all the same is a
/// same-token run, not a phrase.
pub const NGRAM_LEN: usize = 2;

/// How many times that phrase may occur, back to back, before the reply ends.
/// The last copy is kept.
pub const NGRAM_LIMIT: usize = 4;

/// Shown after the words that were kept.
pub const REPEAT_NOTE: &str = "\n\n(Stopped. This reply was repeating.)";

/// What one local chat asks the server to sample with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub repetition_penalty: f64,
    pub max_tokens: u32,
}

/// Penalty and reply cap for `model` (a file name or an API id).
///
/// Hermes loops on one token when the penalty is off, so it gets a slightly
/// stronger penalty and a shorter cap. A 31B-class chat can run longer.
/// Anything else, including the generic `local` id, uses the middle cap.
pub fn sample_for(model: &str) -> Sample {
    let id = model.to_ascii_lowercase();
    if id.contains("hermes") {
        Sample {
            repetition_penalty: 1.15,
            max_tokens: 1024,
        }
    } else if id.contains("31b") || id.contains("70b") || id.contains("72b") || id.contains("405b")
    {
        Sample {
            repetition_penalty: 1.1,
            max_tokens: 4096,
        }
    } else {
        Sample {
            repetition_penalty: 1.1,
            max_tokens: 2048,
        }
    }
}

/// Which name the limits follow: an explicit model id, else the loaded file.
pub fn sample_model<'a>(api_model: &'a str, loaded_file: Option<&str>) -> Cow<'a, str> {
    if api_model != "local" && api_model != "chat" {
        return Cow::Borrowed(api_model);
    }
    match loaded_file {
        Some(name) if !name.is_empty() => Cow::Owned(name.to_string()),
        _ => Cow::Borrowed(api_model),
    }
}

/// Write [`sample_for`] onto a `/v1/chat/completions` body.
///
/// `max_tokens` is left alone when the caller already set one (a short JSON
/// label). Both penalty keys go out: llama-server reads `repeat_penalty`,
/// and the field this app names is `repetition_penalty`.
pub fn apply_sample(body: &mut Value, model: &str) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let sample = sample_for(model);
    obj.insert(
        "repetition_penalty".into(),
        json!(sample.repetition_penalty),
    );
    obj.insert("repeat_penalty".into(), json!(sample.repetition_penalty));
    obj.entry("max_tokens".to_string())
        .or_insert_with(|| json!(sample.max_tokens));
}

/// The execution profile of the model `id` names: a path, a catalog file
/// name, or a catalog or listed id with or without `local:`. `None` when
/// nothing is known about how the model is run.
pub(crate) fn profile_for(id: &str) -> Option<Arc<ExecutionProfile>> {
    let id = id.trim();
    let bare = id.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(id);
    if bare.is_empty() || matches!(bare, "local" | "chat") {
        return None;
    }
    let facts = routing::current();
    let path = Path::new(bare);
    let listed = super::local_swap::catalog_for(path).map_or(bare, |m| m.id);
    let row = facts.model(listed);
    let key = row.and_then(|row| {
        row.profile.as_deref().or_else(|| {
            // An older catalog row names only its architecture.
            facts.arch(row.arch.as_deref()?)?.profile_for(listed)
        })
    });
    if let Some(profile) = key.and_then(|key| facts.profile(key)) {
        return Some(Arc::new(profile.clone()));
    }
    if !path.is_absolute() {
        return None;
    }
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let mut cache = ADDED.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let profile = estimate::read_header(path).ok().map(|h| {
        let mut profile = estimate::estimate(&name, &name, &h, None).execution;
        // No family and no values in the file: the general limits stay.
        if profile.source.is_empty() && h.sampling == Sampling::default() {
            profile.sampling = Default::default();
        }
        Arc::new(profile)
    });
    if cache.len() >= 32 {
        cache.clear();
    }
    cache.insert(key, profile.clone());
    profile
}

type AddedKey = (PathBuf, u64, Option<SystemTime>);
type Added = HashMap<AddedKey, Option<Arc<ExecutionProfile>>>;
static ADDED: Mutex<Option<Added>> = Mutex::new(None);

/// The values `profile` samples with on this turn.
pub(crate) fn family_sampling(
    profile: &ExecutionProfile,
    thinks: bool,
    domain: Domain,
) -> Option<Sampling> {
    let set = &profile.sampling;
    let code = matches!(domain, Domain::Code | Domain::Agentic);
    let thinking = if code {
        set.thinking_code.or(set.thinking)
    } else {
        set.thinking
    };
    if thinks {
        thinking.or(set.non_thinking)
    } else {
        set.non_thinking.or(thinking)
    }
}

/// The request fields [`apply_family_sampling`] writes.
pub(crate) const SAMPLING_KEYS: [&str; 6] = [
    "temperature",
    "top_p",
    "top_k",
    "min_p",
    "repeat_penalty",
    "presence_penalty",
];

/// Write a family's sampling onto a `/v1/chat/completions` body in place of
/// any earlier values. Unset values stay the engine's.
pub(crate) fn apply_family_sampling(body: &mut Value, sampling: &Sampling) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    for key in SAMPLING_KEYS.into_iter().chain(["repetition_penalty"]) {
        obj.remove(key);
    }
    // Through the shortest decimal, so 0.95 doesn't go out as 0.949999988.
    let short = |v: f32| json!(v.to_string().parse::<f64>().unwrap_or(f64::from(v)));
    for (key, value) in [
        ("temperature", sampling.temperature),
        ("top_p", sampling.top_p),
        ("min_p", sampling.min_p),
        ("repeat_penalty", sampling.repeat_penalty),
        ("repetition_penalty", sampling.repeat_penalty),
        ("presence_penalty", sampling.presence_penalty),
    ] {
        if let Some(v) = value {
            obj.insert(key.into(), short(v));
        }
    }
    if let Some(k) = sampling.top_k {
        obj.insert("top_k".into(), json!(k));
    }
}

/// [`SAME_TOKEN_LIMIT`] in code, tables and lists.
pub const STRUCTURED_TOKEN_LIMIT: usize = 256;
/// [`NGRAM_LIMIT`] in code, tables and lists.
pub const STRUCTURED_NGRAM_LIMIT: usize = 32;
/// Characters of one line the guard looks at.
const LINE_CAP: usize = 512;

/// Tokens seen so far, only enough to notice a loop.
#[derive(Debug, Default)]
pub struct LoopGuard {
    tokens: Vec<String>,
    ws_run: usize,
    stopped: bool,
    /// The line being written.
    line: String,
    /// The part of a long line already dropped was structured.
    long_structured: bool,
    /// Inside a fenced code block.
    fenced: bool,
    /// Inside a tool call written as text.
    in_call: bool,
    /// The line before this one was code, a table row or a list item.
    after_structured: bool,
    /// The whole reply is expected to be code.
    code: bool,
}

impl LoopGuard {
    /// A guard for a coding turn, where repetition is ordinary.
    pub fn for_code() -> Self {
        LoopGuard {
            code: true,
            ..LoopGuard::default()
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn relaxed(&self) -> bool {
        self.code
            || self.fenced
            || self.in_call
            || self.long_structured
            || structured_line(&self.line)
            || (self.after_structured && self.line.trim().len() < 4)
    }

    /// Follow `text` through lines, fences and tool calls.
    fn follow(&mut self, text: &str) {
        for ch in text.chars() {
            if ch == '\n' {
                let line = self.line.trim();
                if line.starts_with("```") || line.starts_with("~~~") {
                    self.fenced = !self.fenced;
                    self.after_structured = true;
                } else if !line.is_empty() {
                    self.after_structured = self.long_structured || structured_line(&self.line);
                }
                self.line.clear();
                self.long_structured = false;
                continue;
            }
            if self.line.len() < LINE_CAP {
                self.line.push(ch);
            } else {
                self.long_structured |= structured_line(&self.line);
                let mut cut = LINE_CAP / 2;
                while !self.line.is_char_boundary(cut) {
                    cut += 1;
                }
                self.line.drain(..cut);
                self.line.push(ch);
            }
            if ch == '>' {
                if self.line.ends_with("</tool_call>") {
                    self.in_call = false;
                } else if self.line.ends_with("<tool_call>") {
                    self.in_call = true;
                }
            }
        }
    }

    /// Keep `token` until a loop is complete. Returns whether it was kept.
    pub fn push(&mut self, token: &str) -> bool {
        if self.stopped || token.is_empty() {
            return false;
        }
        self.ws_run = 0;
        self.tokens.push(token.to_string());
        let run = run_len(&self.tokens);
        let phrase = phrase_repeated(&self.tokens, NGRAM_LIMIT);
        if run >= SAME_TOKEN_LIMIT || phrase {
            let relaxed = self.relaxed();
            let token_limit = if relaxed || is_rule(token) {
                STRUCTURED_TOKEN_LIMIT
            } else {
                SAME_TOKEN_LIMIT
            };
            self.stopped = run >= token_limit
                || (phrase && (!relaxed || phrase_repeated(&self.tokens, STRUCTURED_NGRAM_LIMIT)));
        }
        if self.tokens.len() > STRUCTURED_TOKEN_LIMIT {
            let extra = self.tokens.len() - STRUCTURED_TOKEN_LIMIT;
            self.tokens.drain(0..extra);
        }
        true
    }

    /// Track consecutive whitespace characters and stop if they hit `SAME_TOKEN_LIMIT`.
    /// Returns the byte length of `ws` that fit before stopping.
    fn push_whitespace(&mut self, ws: &str) -> usize {
        if self.stopped {
            return 0;
        }
        let mut kept_bytes = 0;
        for (idx, ch) in ws.char_indices() {
            self.ws_run += 1;
            if self.ws_run >= SAME_TOKEN_LIMIT {
                let limit = if self.code || self.fenced || self.in_call {
                    STRUCTURED_TOKEN_LIMIT
                } else {
                    SAME_TOKEN_LIMIT
                };
                if self.ws_run >= limit {
                    self.stopped = true;
                    return idx;
                }
            }
            kept_bytes = idx + ch.len_utf8();
        }
        kept_bytes
    }
}

/// A character rules and borders are drawn with.
fn is_rule(token: &str) -> bool {
    matches!(
        token,
        "-" | "=" | "_" | "*" | "#" | "~" | "+" | "|" | "─" | "═"
    )
}

/// Whether a line reads as a table row, a list item, code or data.
fn structured_line(raw: &str) -> bool {
    let line = raw.trim();
    if line.is_empty() {
        return false;
    }
    let table = line.starts_with('|') || line.matches('|').count() >= 2;
    let bullet = ["- ", "* ", "+ ", "• ", "[ ]", "[x]"]
        .iter()
        .any(|b| line.starts_with(b));
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let numbered = (1..=4).contains(&digits)
        && (line[digits..].starts_with(". ") || line[digits..].starts_with(") "));
    let data = line.starts_with(['{', '[', '<', '}', ']'])
        || (line.starts_with('"') && line.contains("\":"))
        || line.starts_with("//")
        || line.starts_with("```")
        || line.ends_with([';', '{', '}', ']', ','])
        || [
            "()", "=>", "->", "::", "==", " = ", "\":", "</", "/>", "0, 0",
        ]
        .iter()
        .any(|m| line.contains(m));
    let indented = raw.starts_with("    ") || raw.starts_with('\t');
    table || bullet || numbered || data || indented || line.matches(',').count() >= 3
}

/// The start of `piece` that is still worth showing. Empty once the reply
/// has already been cut, or when this piece is only the next repeat.
pub fn keep_prefix<'a>(guard: &mut LoopGuard, piece: &'a str) -> &'a str {
    if guard.stopped() || piece.is_empty() {
        return "";
    }
    let spans = token_spans(piece);
    if spans.is_empty() {
        let end = guard.push_whitespace(piece);
        guard.follow(&piece[..end]);
        return &piece[..end];
    }
    let mut end = 0;
    let mut kept_all = true;
    for (start, stop) in spans {
        guard.follow(&piece[end..stop]);
        if !guard.push(&piece[start..stop]) {
            kept_all = false;
            break;
        }
        end = stop;
        if guard.stopped() {
            kept_all = false;
            break;
        }
    }
    // A piece that was kept in full still tracks any trailing whitespace run.
    if kept_all {
        let tail = &piece[end..];
        let kept_ws = guard.push_whitespace(tail);
        guard.follow(&tail[..kept_ws]);
        if guard.stopped() {
            return &piece[..end + kept_ws];
        }
        return piece;
    }
    &piece[..end]
}

/// Append the note once, when the guard stopped the reply.
pub fn with_note(text: &mut String, stopped: bool) {
    if stopped && !text.contains(REPEAT_NOTE) {
        text.push_str(REPEAT_NOTE);
    }
}

fn run_len(tokens: &[String]) -> usize {
    let Some(last) = tokens.last() else {
        return 0;
    };
    tokens
        .iter()
        .rev()
        .take_while(|token| *token == last)
        .count()
}

fn phrase_repeated(tokens: &[String], limit: usize) -> bool {
    let n = NGRAM_LEN;
    let need = n.saturating_mul(limit);
    if n == 0 || tokens.len() < need {
        return false;
    }
    let gram = &tokens[tokens.len() - n..];
    if gram.iter().all(|token| token == &gram[0]) {
        return false;
    }
    let mut at = tokens.len() - n;
    for _ in 1..limit {
        if at < n || &tokens[at - n..at] != gram {
            return false;
        }
        at -= n;
    }
    true
}

/// Word spans, or one span per character when a word is the same symbol
/// repeated (an emoji run inside one delta). Whitespace is not a token.
fn token_spans(piece: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = piece.char_indices().collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1.is_whitespace() {
            i += 1;
            continue;
        }
        let start_i = i;
        while i < chars.len() && !chars[i].1.is_whitespace() {
            i += 1;
        }
        let word = &chars[start_i..i];
        let repeated_symbol = word.len() > 1
            && !word[0].1.is_alphanumeric()
            && word.iter().all(|(_, ch)| *ch == word[0].1);
        if repeated_symbol {
            for (at, ch) in word {
                spans.push((*at, *at + ch.len_utf8()));
            }
        } else {
            let (at, ch) = word[word.len() - 1];
            spans.push((chars[start_i].0, at + ch.len_utf8()));
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(tokens: &[&str]) -> (String, bool) {
        let mut guard = LoopGuard::default();
        let mut text = String::new();
        for token in tokens {
            if guard.push(token) {
                text.push_str(token);
            }
        }
        let stopped = guard.stopped();
        with_note(&mut text, stopped);
        (text, stopped)
    }

    #[test]
    fn a_repeated_token_is_cut_at_32_and_the_rest_is_dropped() {
        let tokens: Vec<&str> = std::iter::repeat_n("😀", 80).collect();
        let (text, stopped) = kept(&tokens);
        assert!(stopped);
        assert_eq!(text.chars().filter(|ch| *ch == '😀').count(), 32);
        assert!(text.ends_with("(Stopped. This reply was repeating.)"));
        assert_eq!(text, format!("{}{REPEAT_NOTE}", "😀".repeat(32)));
    }

    #[test]
    fn one_delta_of_the_same_emoji_stops_at_the_same_count() {
        let mut guard = LoopGuard::default();
        let chunk = "😀".repeat(80);
        let head = keep_prefix(&mut guard, &chunk);
        assert_eq!(head.chars().count(), 32);
        assert!(guard.stopped());
        assert_eq!(keep_prefix(&mut guard, &chunk), "");
        let mut shown = head.to_string();
        with_note(&mut shown, true);
        assert_eq!(shown, format!("{}{REPEAT_NOTE}", "😀".repeat(32)));
    }

    #[test]
    fn a_repeated_phrase_stops_on_its_fourth_copy() {
        let mut words = Vec::new();
        for _ in 0..6 {
            words.push("Go");
            words.push("team");
        }
        let (text, stopped) = kept(&words);
        assert!(stopped);
        assert_eq!(text, format!("GoteamGoteamGoteamGoteam{REPEAT_NOTE}"));
        assert!(!text.contains("GoteamGoteamGoteamGoteamGo"));
    }

    #[test]
    fn a_normal_reply_is_kept_whole() {
        let reply = "I went to the store and then I went home. The cat sat.";
        let words: Vec<&str> = reply.split_whitespace().collect();
        let (text, stopped) = kept(&words);
        assert!(!stopped);
        assert_eq!(text, words.concat());
        assert!(!text.contains("repeating"));
        let mut guard = LoopGuard::default();
        assert_eq!(keep_prefix(&mut guard, reply), reply);
        assert!(!guard.stopped());
    }

    #[test]
    fn sampling_follows_the_model_and_leaves_a_set_cap_alone() {
        assert_eq!(
            sample_for("Hermes-4-14B-Q4_K_M.gguf"),
            Sample {
                repetition_penalty: 1.15,
                max_tokens: 1024,
            }
        );
        assert_eq!(
            // Size heuristic only (not a catalog lookup): ids containing 31b/70b/…
            sample_for("gemma-4-31b-it-abliterated-q4_k"),
            Sample {
                repetition_penalty: 1.1,
                max_tokens: 4096,
            }
        );
        assert_eq!(
            sample_for("local"),
            Sample {
                repetition_penalty: 1.1,
                max_tokens: 2048,
            }
        );
        assert_eq!(
            sample_model("local", Some("Nous-Hermes-4-14B.gguf")),
            "Nous-Hermes-4-14B.gguf"
        );
        assert_eq!(
            sample_model("Hermes-4-14B.gguf", Some("other.gguf")),
            "Hermes-4-14B.gguf"
        );
        assert_eq!(sample_model("local", None), "local");

        let mut body = json!({"model": "local", "max_tokens": 48});
        apply_sample(&mut body, "Hermes-4-14B.gguf");
        assert_eq!(body["repetition_penalty"].as_f64(), Some(1.15));
        assert_eq!(body["repeat_penalty"].as_f64(), Some(1.15));
        assert_eq!(body["max_tokens"], json!(48));

        let mut open = json!({"model": "local"});
        apply_sample(&mut open, "local");
        assert_eq!(open["max_tokens"], json!(2048));
        assert_eq!(open["repetition_penalty"].as_f64(), Some(1.1));
    }

    #[test]
    fn repeated_whitespace_deltas_trigger_loop_guard() {
        let mut guard = LoopGuard::default();
        for i in 0..80 {
            let chunk = keep_prefix(&mut guard, "\n");
            if i >= SAME_TOKEN_LIMIT - 1 {
                assert!(guard.stopped());
                assert_eq!(chunk, "");
            }
        }
        assert!(guard.stopped());

        let mut single_chunk = LoopGuard::default();
        let repeated = "\n".repeat(80);
        let kept = keep_prefix(&mut single_chunk, &repeated);
        assert!(single_chunk.stopped());
        assert_eq!(kept.chars().count(), SAME_TOKEN_LIMIT - 1);
    }

    fn streamed(mut guard: LoopGuard, text: &str) -> (String, bool) {
        let mut out = String::new();
        for piece in text.split_inclusive([' ', '\n']) {
            out.push_str(keep_prefix(&mut guard, piece));
        }
        (out, guard.stopped())
    }

    #[test]
    fn tables_lists_and_code_may_repeat() {
        for text in [
            format!("| {}\n", "0 | ".repeat(20)),
            "- [ ]\n".repeat(20),
            "- todo\n".repeat(20),
            format!("```\n{}```\n", "x y\n".repeat(20)),
            format!("let a = [{}];", "0, ".repeat(100)),
            format!("<tool_call>{}</tool_call>", "ab cd ".repeat(20)),
            format!("{}\nNotes", "-".repeat(80)),
        ] {
            assert_eq!(streamed(LoopGuard::default(), &text), (text.clone(), false));
        }
        let bare = "ab cd ".repeat(20);
        assert!(streamed(LoopGuard::default(), &bare).1);
        assert_eq!(
            streamed(LoopGuard::for_code(), &bare),
            (bare.clone(), false)
        );
    }

    #[test]
    fn an_endless_table_and_prose_after_code_still_stop() {
        let (out, stopped) = streamed(LoopGuard::default(), &format!("| {}", "0 | ".repeat(100)));
        assert!(stopped);
        assert_eq!(out.split_whitespace().count(), 64);
        let after = format!("```\nlet a = 1;\n```\n{}", "go team ".repeat(10));
        assert!(streamed(LoopGuard::default(), &after).1);
    }

    #[test]
    fn family_sampling_replaces_the_general_values() {
        let profile = profile_for("local:qwen3.6-35b-a3b-cad-ud-q4_k_m").unwrap();
        let pick = |thinks, domain| {
            let mut body = json!({"max_tokens": 100});
            apply_sample(&mut body, "local");
            apply_family_sampling(
                &mut body,
                &family_sampling(&profile, thinks, domain).unwrap(),
            );
            (
                body["temperature"].as_f64().unwrap(),
                body["presence_penalty"].as_f64().unwrap(),
                body["repetition_penalty"].as_f64().unwrap(),
            )
        };
        assert_eq!(pick(true, Domain::Chat), (1.0, 1.5, 1.0));
        assert_eq!(pick(true, Domain::Code), (0.6, 0.0, 1.0));
        assert_eq!(pick(false, Domain::Code), (0.7, 1.5, 1.0));

        let devstral = profile_for("devstral-small2-24b-q4_k_m").unwrap();
        let mut body = json!({});
        apply_sample(&mut body, "local");
        apply_family_sampling(
            &mut body,
            &family_sampling(&devstral, true, Domain::Chat).unwrap(),
        );
        assert_eq!(body, json!({"max_tokens": 2048, "temperature": 0.15}));
        assert!(profile_for("local:small").is_none());
        assert!(profile_for("some-other-model").is_none());
    }

    #[test]
    fn an_added_file_takes_its_architectures_family() {
        let dir = tempfile::tempdir().unwrap();
        let added = |arch: &str| {
            let mut bytes = b"GGUF".to_vec();
            bytes.extend(3u32.to_le_bytes());
            bytes.extend(0u64.to_le_bytes());
            bytes.extend(1u64.to_le_bytes());
            let key = "general.architecture";
            bytes.extend((key.len() as u64).to_le_bytes());
            bytes.extend(key.as_bytes());
            bytes.extend(8u32.to_le_bytes());
            bytes.extend((arch.len() as u64).to_le_bytes());
            bytes.extend(arch.as_bytes());
            let path = dir.path().join(format!("mine-{arch}.gguf"));
            std::fs::write(&path, bytes).unwrap();
            profile_for(&path.to_string_lossy()).unwrap()
        };
        let known = added("gemma4");
        assert_eq!(known.family, "gemma4");
        assert_eq!(
            family_sampling(&known, true, Domain::Chat).unwrap().top_k,
            Some(64)
        );
        let other = added("mystery");
        assert_eq!(family_sampling(&other, false, Domain::Chat), None);
    }
}
