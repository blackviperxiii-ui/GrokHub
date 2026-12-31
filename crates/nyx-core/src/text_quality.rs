//! Shared quality gate for model- and heuristic-generated text.
//!
//! Pure Rust, no network, no GPU. Surfaces call [`evaluate`] or
//! [`evaluate_with`] and drop a [`QualityVerdict::Reject`]. A reject never
//! falls back to the raw source line.

use std::collections::HashSet;

use sha2::{Digest, Sha256};

use crate::is_plain_text;

/// Where the generated line would appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    NeedsAttention,
    QuickChip,
    ProactiveOutreach,
    MemoryCard,
    ChatTitle,
    PulseIdea,
    WorkboardCard,
}

/// Local sensitivity class for a candidate line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    Normal,
    PersonalSensitive,
}

/// Why a candidate was dropped. A reject lists every reason that fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    Empty,
    EchoesSource,
    ThirdPersonUserNarration,
    PassiveOrNotActionable,
    SensitiveOnAmbientSurface,
    SecretOrNonPlainText,
    TooLong,
}

/// Outcome of [`evaluate`] / [`evaluate_with`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QualityVerdict {
    Accept {
        dedup_key: String,
        sensitivity: Sensitivity,
    },
    Reject(Vec<RejectReason>),
}

/// Privacy tag applied to Tier B sensitive memories saved explicitly by the user.
pub const PRIVATE_SENSITIVE_TAG: &str = "private:sensitive";

/// Evaluate `candidate` for `surface` with no source turns.
///
/// [`Surface::MemoryCard`] treats the call as private in-chat storage.
pub fn evaluate(surface: Surface, candidate: &str) -> QualityVerdict {
    let private = matches!(surface, Surface::MemoryCard);
    evaluate_with(surface, candidate, &[], private)
}

/// True when `text` contains Tier A secrets (API keys, tokens, passwords,
/// private keys, credentials, card numbers, SSNs, national IDs, or bank details)
/// that must never be stored in any generated memory or fed into new generations.
pub fn contains_tier_a_secret(text: &str) -> bool {
    !is_plain_text(text)
        || crate::redact::holds_secret(text)
        || crate::amr::unsafe_to_learn(text).is_some()
        || crate::pii::has_financial_or_gov_id(text)
}

/// True when `text` contains Tier A secrets or personal identifiers
/// (API keys, tokens, passwords, private keys, emails, phones, SSNs, cards,
/// national IDs, bank details, or street addresses).
pub fn contains_tier_a(text: &str) -> bool {
    contains_tier_a_secret(text) || crate::pii::redact_pii(text).1 > 0
}

/// Evaluate a structured open loop (`next_action`, optional `why_now`,
/// optional `target_artifact`) against the Needs Attention quality and
/// Tier A/B privacy gates.
pub fn evaluate_open_loop(
    next_action: &str,
    why_now: Option<&str>,
    target_artifact: Option<&str>,
    sources: &[&str],
) -> QualityVerdict {
    let why = why_now.map(str::trim).filter(|s| !s.is_empty());
    let art = target_artifact.map(str::trim).filter(|s| !s.is_empty());
    let mut reasons = match evaluate_with(Surface::NeedsAttention, next_action, sources, false) {
        QualityVerdict::Accept { .. } => Vec::new(),
        QualityVerdict::Reject(r) => r,
    };

    let mut extra_tier_a = false;
    let mut extra_tier_b = false;
    let mut extra_third_person = false;

    if let Some(w) = why {
        if contains_tier_a(w) {
            extra_tier_a = true;
            push_unique(&mut reasons, RejectReason::SecretOrNonPlainText);
        }
        if classify_sensitivity(w) == Sensitivity::PersonalSensitive {
            extra_tier_b = true;
            push_unique(&mut reasons, RejectReason::SensitiveOnAmbientSurface);
        }
        if is_third_person_user_narration(w) {
            extra_third_person = true;
            push_unique(&mut reasons, RejectReason::ThirdPersonUserNarration);
        }
    }
    if let Some(a) = art {
        if contains_tier_a(a) {
            extra_tier_a = true;
            push_unique(&mut reasons, RejectReason::SecretOrNonPlainText);
        }
        if classify_sensitivity(a) == Sensitivity::PersonalSensitive {
            extra_tier_b = true;
            push_unique(&mut reasons, RejectReason::SensitiveOnAmbientSurface);
        }
    }

    if reasons == [RejectReason::PassiveOrNotActionable]
        && !extra_tier_a
        && !extra_tier_b
        && !extra_third_person
        && has_waiting_stem(next_action)
        && !has_hard_passive_stem(next_action)
    {
        let mut combined = next_action.trim().to_ascii_lowercase();
        if let Some(w) = why {
            combined.push(' ');
            combined.push_str(&w.to_ascii_lowercase());
        }
        if let Some(a) = art {
            combined.push(' ');
            combined.push_str(&a.to_ascii_lowercase());
        }
        if !has_hard_passive_stem(&combined)
            && !has_vague_waiting_filler(&combined)
            && (has_time_bound_hint(&combined) || has_concrete_unblock_condition(&combined))
        {
            reasons.clear();
        }
    }

    if reasons.is_empty() {
        QualityVerdict::Accept {
            dedup_key: dedup_key(next_action.trim()),
            sensitivity: Sensitivity::Normal,
        }
    } else {
        QualityVerdict::Reject(reasons)
    }
}

fn push_unique(reasons: &mut Vec<RejectReason>, reason: RejectReason) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// Evaluate `candidate` against the user turns it was derived from.
///
/// `private_surface_only` must be true for a [`Surface::MemoryCard`] line
/// that may hold [`Sensitivity::PersonalSensitive`] text. Other surfaces
/// ignore the flag.
pub fn evaluate_with(
    surface: Surface,
    candidate: &str,
    sources: &[&str],
    private_surface_only: bool,
) -> QualityVerdict {
    let trimmed = candidate.trim();
    let mut reasons = Vec::new();

    if trimmed.is_empty() {
        reasons.push(RejectReason::Empty);
        return QualityVerdict::Reject(reasons);
    }
    if trimmed.chars().count() > max_chars(surface) {
        reasons.push(RejectReason::TooLong);
    }
    if contains_tier_a(trimmed) || sources.iter().any(|source| contains_tier_a_secret(source)) {
        reasons.push(RejectReason::SecretOrNonPlainText);
    }

    let sensitivity = if classify_sensitivity(trimmed) == Sensitivity::PersonalSensitive
        || sources
            .iter()
            .any(|source| classify_sensitivity(source) == Sensitivity::PersonalSensitive)
    {
        Sensitivity::PersonalSensitive
    } else {
        Sensitivity::Normal
    };

    if matches!(surface, Surface::MemoryCard) {
        let explicit_private =
            private_surface_only && sensitivity == Sensitivity::PersonalSensitive;
        if !explicit_private {
            if is_transient_memory(trimmed) {
                reasons.push(RejectReason::PassiveOrNotActionable);
                if is_third_person_user_narration(trimmed) {
                    reasons.push(RejectReason::ThirdPersonUserNarration);
                }
            }
            if sources.iter().any(|source| is_memory_echo(trimmed, source)) {
                reasons.push(RejectReason::EchoesSource);
            }
        }
    } else {
        if sources.iter().any(|source| is_echo(trimmed, source)) {
            reasons.push(RejectReason::EchoesSource);
        }
        if third_person_surface(surface) && is_third_person_user_narration(trimmed) {
            reasons.push(RejectReason::ThirdPersonUserNarration);
        }
        if action_surface(surface) && !has_actionable_value(trimmed) {
            reasons.push(RejectReason::PassiveOrNotActionable);
        }
    }

    if sensitivity == Sensitivity::PersonalSensitive
        && rejects_sensitive(surface, private_surface_only)
    {
        reasons.push(RejectReason::SensitiveOnAmbientSurface);
    }

    if reasons.is_empty() {
        QualityVerdict::Accept {
            dedup_key: dedup_key(trimmed),
            sensitivity,
        }
    } else {
        QualityVerdict::Reject(reasons)
    }
}

/// True when `candidate` on [`Surface::MemoryCard`] is a verbatim or near-verbatim
/// echo of a transient chat turn (or an un-synthesized raw first-person line).
/// Durable preferences are allowed to share words with the user's statement.
pub fn is_memory_echo(candidate: &str, source: &str) -> bool {
    if !is_echo(candidate, source) {
        return false;
    }
    is_transient_memory(source)
        || is_transient_memory(candidate)
        || is_raw_first_person_ephemeral_echo(candidate)
}

fn is_raw_first_person_ephemeral_echo(text: &str) -> bool {
    let lower = collapse_ws(&text.to_ascii_lowercase());
    const STANDING_PREFIXES: &[&str] = &[
        "always ",
        "never ",
        "i prefer ",
        "i use ",
        "i usually ",
        "i always ",
        "i never ",
        "i live in ",
        "i play ",
        "i work at ",
        "i work as ",
        "i own ",
        "i run ",
        "i code ",
        "i write ",
        "i build ",
        "i collect ",
        "i enjoy ",
        "my favorite ",
        "my favourite ",
        "my timezone ",
        "my primary ",
        "my editor ",
        "my browser ",
        "my os ",
        "my gpu ",
        "my setup ",
    ];
    if STANDING_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return false;
    }
    const RAW_FIRST_PERSON: &[&str] = &["i'm ", "im ", "i am ", "i've ", "i was ", "i feel "];
    RAW_FIRST_PERSON.iter().any(|p| lower.starts_with(p))
}

/// True when `text` is an ephemeral status update, venting/emotional state,
/// one-off task status, non-durable chat noise, or third-person narration of a
/// transient chat turn. Durable facts, preferences, and constraints return `false`.
pub fn is_transient_memory(text: &str) -> bool {
    if crate::learning::classify_non_durable(text).is_some() {
        return true;
    }
    let lower = collapse_ws(&text.to_ascii_lowercase());
    if has_waiting_stem(&lower) || has_hard_passive_stem(&lower) || has_vague_waiting_filler(&lower)
    {
        return true;
    }
    const TRANSIENT_PHRASES: &[&str] = &[
        // Usage / quota / rate-limit status
        "usage reset",
        "usage to reset",
        "quota reset",
        "rate limit",
        "hit my usage",
        "usage cap",
        // Emotional / mood / venting states
        "feeling ",
        "feels ",
        "felt ",
        "stressed out",
        "burned out",
        "burnt out",
        "exhausted",
        "tired today",
        "so tired",
        "really tired",
        "frustrated",
        "annoyed",
        "venting",
        "rough day",
        "bad day",
        "rough morning",
        "tough day",
        "long day",
        "overwhelmed",
        "anxious",
        "freaking out",
        "losing my mind",
        "bored right now",
        "hungry right now",
        "sleepy",
        "mood is",
        // One-off task / turn status
        "currently working on",
        "currently debugging",
        "currently fixing",
        "currently running",
        "currently stuck",
        "stuck on ",
        "just finished ",
        "just started ",
        "about to grab",
        "grabbing coffee",
        "on my way",
        "be right back",
        "right now",
        "at the moment",
        "for now",
        // Third-person chat-turn narration of transient/meta events
        "check if user",
        "user mentioned",
        "the user mentioned",
        "user said",
        "the user said",
        "user asked",
        "the user asked",
        "user feels",
        "the user feels",
        "user is feeling",
        "the user is feeling",
        "user is waiting",
        "the user is waiting",
        "user wants to know",
        "the user wants to know",
    ];
    TRANSIENT_PHRASES
        .iter()
        .any(|p| contains_word_phrase(&lower, p.trim_end()))
        && !lower.starts_with("always ")
        && !lower.starts_with("never ")
}

/// True when `proposal` repeats `source` closely enough to drop.
///
/// Stronger than [`legacy_echoes_source`]: stemmed stopword-stripped overlap,
/// copied-fragment coverage, and character 4-gram overlap, with NO hard reject
/// on a single 4-word shared topic phrase alone. An imperative that adds a new
/// action verb or next step is kept even when it shares topic nouns, while
/// third-person narration gets no novelty credit.
/// Note: all numeric thresholds below are untested defaults until tuned on a
/// larger labeled corpus.
pub fn is_echo(proposal: &str, source: &str) -> bool {
    if novel_action(proposal, source) {
        return false;
    }

    let p = collapse_ws(&proposal.to_ascii_lowercase());
    let s = collapse_ws(&source.to_ascii_lowercase());
    let p_words: Vec<&str> = p.split_whitespace().collect();
    let s_words: Vec<&str> = s.split_whitespace().collect();
    if s_words.len() >= 3
        && s.chars().count() >= 12
        && (p == s
            || (p.contains(&s) && (s_words.len() as f32 / p_words.len().max(1) as f32) >= 0.60))
    {
        return true;
    }

    let src_raw = raw_words(source);
    let prop_raw = raw_words(proposal);
    if prop_raw.len() >= 4 && copied_fragment_coverage(&prop_raw, &src_raw, 3) >= 0.60 {
        return true;
    }

    let src_tok = content_tokens(source);
    let prop_tok = content_tokens(proposal);
    if prop_tok.len() >= 3 && src_tok.len() >= 3 {
        let j = jaccard_tokens(&prop_tok, &src_tok);
        let c = containment(&prop_tok, &src_tok);
        if j >= 0.55 || c >= 0.80 {
            return true;
        }
    }

    let src_g = char_ngrams(source, 4);
    let prop_g = char_ngrams(proposal, 4);
    prop_g.len() >= 8 && src_g.len() >= 8 && jaccard_set(&prop_g, &src_g) >= 0.72
}

/// Original 4-word window and substring check used by chips and review.
pub fn legacy_echoes_source(proposal: &str, source: &str) -> bool {
    if repeats_words(proposal, source) {
        return true;
    }
    let proposal = collapse_ws(&proposal.to_ascii_lowercase());
    let source = collapse_ws(&source.to_ascii_lowercase());
    let words = source.split_whitespace().count();
    words >= 3 && source.chars().count() >= 12 && (proposal == source || proposal.contains(&source))
}

/// Third-person talk about the person, written as if to a case file.
pub fn is_third_person_user_narration(text: &str) -> bool {
    let lower = collapse_ws(&text.to_ascii_lowercase());
    if the_user_narrates(&lower) {
        return true;
    }
    const NEEDLES: &[&str] = &[
        "check if user",
        "user feels",
        "user wants",
        "user is",
        "user mentioned",
        "fire them",
        "their employer",
    ];
    NEEDLES.iter().any(|n| contains_word_phrase(&lower, n))
}

/// True when the line asks for a next step the person can take.
pub fn has_actionable_value(text: &str) -> bool {
    if has_hard_passive_stem(text) {
        return false;
    }
    let lower = collapse_ws(&text.to_ascii_lowercase());
    if has_waiting_stem(&lower) {
        return !has_vague_waiting_filler(&lower)
            && (has_time_bound_hint(&lower) || has_concrete_unblock_condition(&lower));
    }
    starts_with_imperative(&lower)
        || second_person_ask(&lower)
        || decision_question(&lower)
        || has_time_bound_hint(&lower)
        || has_artifact(&lower)
}

/// Deterministic local classifier. No model call.
pub fn classify_sensitivity(text: &str) -> Sensitivity {
    let lower = text.to_ascii_lowercase();
    if pip_is_personal(text, &lower)
        || panic_is_personal(&lower)
        || collections_is_personal(&lower)
        || conservative_is_personal(&lower)
    {
        return Sensitivity::PersonalSensitive;
    }
    if SENSITIVE.iter().any(|n| {
        *n != "pip"
            && *n != "panic"
            && *n != "collections"
            && *n != "conservative"
            && contains_phrase(&lower, n)
    }) {
        Sensitivity::PersonalSensitive
    } else {
        Sensitivity::Normal
    }
}

/// True when the user is explicitly asking Chat to recall private/personal
/// memory (Tier B). Ambient prompts and ordinary turns must not surface those
/// rows; only an ask like this may inject them.
pub fn explicit_private_recall_ask(user_text: &str) -> bool {
    let lower = user_text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const PHRASES: &[&str] = &[
        "what do you remember",
        "what you've remembered",
        "what you remember",
        "do you remember",
        "recall my",
        "recall what",
        "recall the",
        "remind me what you know",
        "what do you know about me",
        "what you know about me",
        "tell me what you know about",
        "tell me what you remember",
        "what's in my memory",
        "whats in my memory",
        "from your memory",
        "check your memory",
        "look up what you know",
        "pull up what you remember",
        "remember about my",
        "memories about",
        "my saved memory",
        "my private memory",
        "what have you saved about",
        "what did you save about",
    ];
    PHRASES.iter().any(|p| lower.contains(p))
}

/// Stopword-stripped stem hash. Casing, punctuation, and stopwords drop out.
pub fn dedup_key(text: &str) -> String {
    let stem = content_tokens(text).join(" ");
    let digest = Sha256::digest(stem.as_bytes());
    hex::encode(digest)
}

/// Deterministic, no-model title cleanup: takes the first non-empty line,
/// iteratively strips conversational filler prefixes, trims trailing sentence
/// punctuation when filler was stripped, capitalizes the new lead char if ASCII
/// lowercase (preserving acronyms like `K2`, `PR`, `GPU`), and cuts at a clause
/// or word boundary within `max_chars` without leaving trailing fragments.
pub fn concise_title(raw: &str, max_chars: usize) -> String {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let collapsed = collapse_ws(line);
    if collapsed.is_empty() || max_chars == 0 {
        return String::new();
    }

    let (mut cleaned, stripped_any) = strip_title_fillers(&collapsed);
    if cleaned.is_empty() {
        return String::new();
    }

    if stripped_any {
        cleaned = cleaned
            .trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ',' | ':' | '-' | '—' | '–')
            })
            .trim_end_matches(['?', '.', '!'])
            .trim()
            .to_string();
        if cleaned.is_empty() {
            return String::new();
        }
        cleaned = capitalize_first_ascii(&cleaned);
    }

    if cleaned.chars().count() > max_chars {
        cleaned = truncate_title_cleanly(&cleaned, max_chars);
    }
    cleaned
}

fn strip_title_fillers(input: &str) -> (String, bool) {
    // Ordered longest-first within each category so multi-word prefixes match
    // before shorter sub-prefixes.
    const FILLER_PREFIXES: &[&str] = &[
        // Polite / request wrappers
        "can you please help me figure out",
        "could you please help me figure out",
        "can you help me figure out",
        "could you help me figure out",
        "would you help me figure out",
        "please help me figure out",
        "help me figure out",
        "can you please help me",
        "could you please help me",
        "can you help me",
        "could you help me",
        "would you help me",
        "please help me",
        "help me",
        "can you please",
        "could you please",
        "would you please",
        "will you please",
        "i need you to",
        "i want you to",
        "can you",
        "could you",
        "would you",
        "will you",
        "i need to",
        "i want to",
        "i'd like to",
        "id like to",
        "please",
        "let's",
        "lets",
        // Lead-ins
        "so i was wondering",
        "so i was thinking",
        "i was wondering",
        "i was thinking",
        "i am getting ready to",
        "i'm getting ready to",
        "im getting ready to",
        "just a quick question",
        "quick question",
        "just wondering",
        "by the way",
        "btw",
        // Greetings / address
        "good afternoon",
        "good morning",
        "good evening",
        "hello there",
        "hey there",
        "hi there",
        "okay nyx",
        "hello nyx",
        "hey nyx",
        "hi nyx",
        "yo nyx",
        "ok nyx",
        "hello grok",
        "hey grok",
        "hi grok",
        "alright",
        "hello",
        "okay",
        "hey",
        "nyx",
        "well",
        "ok",
        "so",
        "hi",
        "yo",
        "um",
        "uh",
    ];
    let mut current = input.trim();
    let mut stripped_any = false;
    loop {
        let lower = current.to_ascii_lowercase();
        let mut matched_len = None;
        for prefix in FILLER_PREFIXES {
            if let Some(after) = lower.strip_prefix(prefix) {
                let boundary_ok = after.is_empty()
                    || after.starts_with(|c: char| {
                        c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '—' | '–' | '!' | '?' | '.')
                    });
                if boundary_ok {
                    matched_len = Some(prefix.len());
                    break;
                }
            }
        }
        let Some(len) = matched_len else {
            break;
        };
        let rest = current[len..]
            .trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '—' | '–' | '!' | '?' | '.')
            })
            .trim();
        stripped_any = true;
        current = rest;
        if current.is_empty() {
            break;
        }
    }
    (current.to_string(), stripped_any)
}

fn capitalize_first_ascii(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if first.is_ascii_lowercase() {
        let mut out = String::with_capacity(s.len());
        out.push(first.to_ascii_uppercase());
        out.push_str(chars.as_str());
        out
    } else {
        s.to_string()
    }
}

fn truncate_title_cleanly(s: &str, max_chars: usize) -> String {
    let min_clause = 18.min(max_chars);
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let byte_limit = chars[max_chars].0;
    let window = &s[..byte_limit];

    // Prefer a natural clause boundary inside [min_clause, max_chars].
    let mut best_clause: Option<usize> = None;
    for delim in [". ", "; ", "! ", "? ", " — ", " - ", ", "] {
        let mut search = 0;
        while let Some(rel) = s[search..].find(delim) {
            let pos = search + rel;
            let char_pos = s[..pos].chars().count();
            if char_pos > max_chars {
                break;
            }
            if char_pos >= min_clause && best_clause.is_none_or(|b| pos > b) {
                best_clause = Some(pos);
            }
            search = pos + delim.len();
        }
    }
    let cut = if let Some(pos) = best_clause {
        &s[..pos]
    } else if let Some(ws) = window.rfind(char::is_whitespace) {
        &s[..ws]
    } else if s[byte_limit..].starts_with(char::is_whitespace) {
        window
    } else {
        // Single unbroken token longer than max_chars.
        window
    };

    trim_title_fragments(cut)
}

fn trim_title_fragments(cut: &str) -> String {
    const DANGLING: &[&str] = &[
        "and", "or", "but", "with", "for", "to", "of", "in", "on", "at", "the", "a", "an", "my",
        "our", "your", "that", "which", "when", "while", "if", "as", "by", "from", "into",
    ];
    const TRAILING_PUNCT: [char; 10] = [',', ';', ':', '-', '—', '–', '(', '[', '"', '\''];
    let mut out = cut
        .trim()
        .trim_end_matches(TRAILING_PUNCT)
        .trim()
        .to_string();
    while let Some((head, last)) = out.rsplit_once(char::is_whitespace) {
        let last_clean = last
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        if DANGLING.contains(&last_clean.as_str()) {
            out = head
                .trim()
                .trim_end_matches(TRAILING_PUNCT)
                .trim()
                .to_string();
        } else {
            break;
        }
    }
    out
}

/// One retry hint for a local model. Callers drop the item after that retry.
pub fn rejection_feedback(reasons: &[RejectReason]) -> String {
    if reasons.is_empty() {
        return "Rejected.".into();
    }
    let parts: Vec<&str> = reasons.iter().map(|r| reason_phrase(*r)).collect();
    format!("Rejected: {}.", parts.join("; "))
}

fn reason_phrase(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Empty => "empty",
        RejectReason::EchoesSource => "echoes the source chat",
        RejectReason::ThirdPersonUserNarration => "third-person user narration",
        RejectReason::PassiveOrNotActionable => "passive status, not a next step",
        RejectReason::SensitiveOnAmbientSurface => "personal or sensitive on an ambient surface",
        RejectReason::SecretOrNonPlainText => "secret or not plain text",
        RejectReason::TooLong => "too long",
    }
}

fn max_chars(surface: Surface) -> usize {
    match surface {
        Surface::QuickChip => 120,
        Surface::ChatTitle => 52,
        Surface::NeedsAttention | Surface::PulseIdea => 180,
        Surface::ProactiveOutreach | Surface::WorkboardCard => 240,
        Surface::MemoryCard => 400,
    }
}

fn third_person_surface(surface: Surface) -> bool {
    match surface {
        Surface::NeedsAttention
        | Surface::QuickChip
        | Surface::ProactiveOutreach
        | Surface::PulseIdea
        | Surface::ChatTitle => true,
        Surface::MemoryCard | Surface::WorkboardCard => false,
    }
}

fn action_surface(surface: Surface) -> bool {
    match surface {
        Surface::NeedsAttention | Surface::QuickChip | Surface::ProactiveOutreach => true,
        Surface::MemoryCard | Surface::ChatTitle | Surface::PulseIdea | Surface::WorkboardCard => {
            false
        }
    }
}

fn rejects_sensitive(surface: Surface, private_surface_only: bool) -> bool {
    match surface {
        Surface::NeedsAttention
        | Surface::QuickChip
        | Surface::ProactiveOutreach
        | Surface::PulseIdea
        | Surface::ChatTitle => true,
        Surface::MemoryCard => !private_surface_only,
        Surface::WorkboardCard => false,
    }
}

fn strip_action_wrapper(lower: &str) -> &str {
    for prefix in ["i can ", "should we ", "want me to ", "want to "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    lower
}

fn novel_action(proposal: &str, source: &str) -> bool {
    if passive_stem(proposal) || is_third_person_user_narration(proposal) {
        return false;
    }
    let prop_lower = collapse_ws(&proposal.to_ascii_lowercase());
    let body = strip_action_wrapper(&prop_lower);
    let lead_verb = body
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    if !IMPERATIVE.contains(&lead_verb) {
        return false;
    }
    let mut src_stems: HashSet<String> = content_tokens(source).into_iter().collect();
    for w in raw_words(source) {
        src_stems.insert(stem(&w));
    }
    let prop_toks = content_tokens(body);
    // Beta (#3643): hollow person-refs never count as novelty.
    // PR (#3645): compare against stemmed source tokens (incl. raw words).
    let has_new_topic_token = prop_toks
        .iter()
        .any(|tok| !src_stems.contains(tok) && !non_novel_token(tok));
    if has_new_topic_token {
        return true;
    }
    // Rescue when a genuinely new action verb leads the proposal, unless it is
    // merely a thin wrapper verb pasted in front of a verbatim copy of source,
    // or a new imperative pasted onto a high-coverage echo of the source.
    const THIN_WRAPPERS: &[&str] = &["check", "continue", "follow", "pick"];
    let lead_stem = stem(lead_verb);
    if src_stems.contains(&lead_stem) {
        return false;
    }
    let src_clean = collapse_ws(&source.to_ascii_lowercase());
    let body_rest = body
        .split_once(char::is_whitespace)
        .map(|(_, r)| r.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '?' | '!')))
        .unwrap_or("");
    let thin_verbatim = THIN_WRAPPERS.contains(&lead_verb)
        && !src_clean.is_empty()
        && (body_rest == src_clean || body_rest.contains(&src_clean));
    if thin_verbatim {
        return false;
    }
    let prop_raw = raw_words(body);
    let src_raw = raw_words(source);
    if prop_raw.len() >= 4 && copied_fragment_coverage(&prop_raw, &src_raw, 3) >= 0.60 {
        return false;
    }
    true
}

/// Tokens that never rescue an echo: action verbs already required, plus
/// hollow person-references that add no concrete next step.
fn non_novel_token(tok: &str) -> bool {
    IMPERATIVE.contains(&tok)
        || matches!(
            tok,
            "user" | "them" | "their" | "they" | "he" | "she" | "him" | "her" | "his"
        )
}

fn repeats_words(proposal: &str, source: &str) -> bool {
    let src = legacy_words(source);
    let prop = legacy_words(proposal);
    if src.len() < 4 || prop.len() < 4 {
        return false;
    }
    src.windows(4)
        .any(|window| prop.windows(4).any(|part| part == window))
}

fn legacy_words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_ascii_lowercase())
        .collect()
}

fn raw_words(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let is_version_dot = c == '.'
            && i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit();
        if c.is_alphanumeric() || is_version_dot {
            for lc in c.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn content_tokens(s: &str) -> Vec<String> {
    raw_words(s)
        .into_iter()
        .filter(|w| !is_stopword(w))
        .map(|w| {
            if w.chars().all(|c| c.is_ascii_digit()) {
                w
            } else {
                stem(&w)
            }
        })
        .collect()
}

fn stem(word: &str) -> String {
    let w = word.to_lowercase();
    for suffix in ["ing", "ed", "es", "s"] {
        if w.len() > suffix.len() + 2 && w.ends_with(suffix) {
            return w[..w.len() - suffix.len()].to_string();
        }
    }
    w
}

fn is_stopword(word: &str) -> bool {
    STOPWORDS.contains(&word)
}

/// Fraction of words in `proposal` covered by any contiguous `min_run`-word
/// slice that also appears verbatim in `source`.
fn copied_fragment_coverage(proposal: &[String], source: &[String], min_run: usize) -> f32 {
    if proposal.is_empty() || proposal.len() < min_run || source.len() < min_run {
        return 0.0;
    }
    let src_windows: HashSet<&[String]> = source.windows(min_run).collect();
    let mut covered = vec![false; proposal.len()];
    for (idx, window) in proposal.windows(min_run).enumerate() {
        if src_windows.contains(window) {
            for slot in &mut covered[idx..idx + min_run] {
                *slot = true;
            }
        }
    }
    let hit = covered.into_iter().filter(|b| *b).count();
    hit as f32 / proposal.len() as f32
}

fn jaccard_tokens(a: &[String], b: &[String]) -> f32 {
    let aa: HashSet<&str> = a.iter().map(String::as_str).collect();
    let bb: HashSet<&str> = b.iter().map(String::as_str).collect();
    jaccard_str(&aa, &bb)
}

fn containment(proposal: &[String], source: &[String]) -> f32 {
    if proposal.is_empty() {
        return 0.0;
    }
    let src: HashSet<&str> = source.iter().map(String::as_str).collect();
    let hit = proposal.iter().filter(|t| src.contains(t.as_str())).count();
    hit as f32 / proposal.len() as f32
}

fn char_ngrams(s: &str, n: usize) -> HashSet<String> {
    let chars: Vec<char> = collapse_ws(&s.to_lowercase())
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ')
        .collect();
    if chars.len() < n {
        return HashSet::new();
    }
    chars.windows(n).map(|w| w.iter().collect()).collect()
}

fn jaccard_set(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let union = a.union(b).count() as f32;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn jaccard_str(a: &HashSet<&str>, b: &HashSet<&str>) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let union = a.union(b).count() as f32;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_hard_passive_stem(text: &str) -> bool {
    let lower = collapse_ws(&text.to_ascii_lowercase());
    const STEMS: &[&str] = &[
        "job hunting while",
        "four upgrades carded",
        "user mentioned",
    ];
    STEMS.iter().any(|s| lower.contains(s))
}

fn has_waiting_stem(text: &str) -> bool {
    let lower = collapse_ws(&text.to_ascii_lowercase());
    const STEMS: &[&str] = &["waiting on", "waiting for", "waiting until"];
    STEMS.iter().any(|s| lower.contains(s))
}

fn has_vague_waiting_filler(lower: &str) -> bool {
    const FILLER: &[&str] = &[
        "usage to reset",
        "more is sorted",
        "getting more done",
        "things settle",
    ];
    FILLER.iter().any(|s| lower.contains(s))
}

fn has_concrete_unblock_condition(lower: &str) -> bool {
    if has_vague_waiting_filler(lower) {
        return false;
    }
    const MARKERS: &[&str] = &[
        "once ",
        "when ",
        "after ",
        "unblock",
        "if no reply",
        "until ",
    ];
    const EVENTS: &[&str] = &[
        "ci",
        "pr",
        "review",
        "reply",
        "response",
        "approval",
        "approved",
        "merge",
        "merged",
        "build",
        "deploy",
        "release",
        "green",
        "passes",
        "pass",
        "lands",
        "ships",
        "arrives",
        "delivered",
        "quote",
        "invoice",
        "confirmation",
        "print finishes",
        "test",
        "checks",
        "signed",
    ];
    const ARTIFACT_VERBS: &[&str] = &[
        "merge", "deploy", "review", "follow", "ship", "reply", "check", "approved", "passes",
        "green", "once", "when", "after",
    ];
    let has_marker = MARKERS.iter().any(|m| lower.contains(m));
    let has_event = EVENTS.iter().any(|e| contains_phrase(lower, e));
    if has_marker && has_event {
        return true;
    }
    has_artifact(lower) && ARTIFACT_VERBS.iter().any(|v| contains_word(lower, v))
}

fn passive_stem(text: &str) -> bool {
    if has_hard_passive_stem(text) {
        return true;
    }
    let lower = collapse_ws(&text.to_ascii_lowercase());
    has_waiting_stem(&lower)
        && (has_vague_waiting_filler(&lower)
            || !(has_time_bound_hint(&lower) || has_concrete_unblock_condition(&lower)))
}

pub(crate) fn starts_with_imperative(lower: &str) -> bool {
    let first = lower
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    IMPERATIVE.contains(&first)
}

fn second_person_ask(lower: &str) -> bool {
    lower.contains('?')
        && (lower.contains(" you") || lower.starts_with("you") || lower.contains("your"))
}

fn decision_question(lower: &str) -> bool {
    if lower.starts_with("whether to ") {
        return true;
    }
    if !lower.contains('?') {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "should we ",
        "should i ",
        "which ",
        "do we ",
        "can we ",
        "what ",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// True when `text` contains a concrete due time, weekday, date, or relative deadline.
pub fn has_time_bound_hint(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const DAYS: &[&str] = &[
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
        "today",
        "tomorrow",
        "tonight",
        "eod",
    ];
    if DAYS.iter().any(|d| contains_word(&lower, d)) {
        return true;
    }
    const PHRASES: &[&str] = &[
        "end of day",
        "end of week",
        "next week",
        "next month",
        "this week",
        "this morning",
        "this afternoon",
        "this evening",
    ];
    if PHRASES.iter().any(|p| contains_word_phrase(&lower, p)) {
        return true;
    }
    lower.contains(" a.m.")
        || lower.contains(" p.m.")
        || lower.contains(" am ")
        || lower.contains(" pm ")
        || lower.ends_with(" am")
        || lower.ends_with(" pm")
        || has_clock(&lower)
        || has_iso_date(&lower)
        || has_month_day(&lower)
        || has_relative_duration(&lower)
}

fn has_clock(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i].is_ascii_digit() && bytes[i + 1] == b':' && bytes[i + 2].is_ascii_digit() {
            return true;
        }
    }
    false
}

fn has_iso_date(lower: &str) -> bool {
    let b = lower.as_bytes();
    if b.len() < 10 {
        return false;
    }
    for i in 0..=b.len() - 10 {
        let before_ok = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        let after_ok = i + 10 == b.len() || !b[i + 10].is_ascii_alphanumeric();
        if before_ok
            && after_ok
            && b[i..i + 4].iter().all(u8::is_ascii_digit)
            && b[i + 4] == b'-'
            && b[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && b[i + 7] == b'-'
            && b[i + 8..i + 10].iter().all(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn has_month_day(lower: &str) -> bool {
    const MONTHS: &[&str] = &[
        "jan",
        "january",
        "feb",
        "february",
        "mar",
        "march",
        "apr",
        "april",
        "may",
        "jun",
        "june",
        "jul",
        "july",
        "aug",
        "august",
        "sep",
        "sept",
        "september",
        "oct",
        "october",
        "nov",
        "november",
        "dec",
        "december",
    ];
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    tokens.windows(2).any(|w| {
        MONTHS.contains(&w[0])
            && w[1].chars().next().is_some_and(|c| c.is_ascii_digit())
            && w[1].chars().take_while(char::is_ascii_digit).count() <= 2
    })
}

fn has_relative_duration(lower: &str) -> bool {
    const UNITS: &[&str] = &[
        "min", "mins", "minute", "minutes", "hr", "hrs", "hour", "hours", "day", "days", "week",
        "weeks",
    ];
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    tokens
        .windows(3)
        .any(|w| w[0] == "in" && w[1].chars().all(|c| c.is_ascii_digit()) && UNITS.contains(&w[2]))
}

fn has_artifact(lower: &str) -> bool {
    if lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("pr #")
        || (lower.contains('#') && lower.chars().any(|c| c.is_ascii_digit()))
    {
        return true;
    }
    const EXTS: &[&str] = &[".rs", ".ts", ".tsx", ".md", ".json", ".3mf", ".gcode"];
    lower
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '(' | ')' | '`'))
        .any(|tok| {
            let trimmed = tok.trim_matches(|c: char| matches!(c, '.' | '"' | '\''));
            EXTS.iter().any(|ext| {
                trimmed.len() > ext.len()
                    && trimmed.ends_with(ext)
                    && trimmed[..trimmed.len() - ext.len()]
                        .chars()
                        .last()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            })
        })
}

fn contains_phrase(hay: &str, needle: &str) -> bool {
    if needle.chars().any(|c| c.is_whitespace()) {
        contains_word_phrase(hay, needle)
    } else {
        contains_word(hay, needle)
    }
}

fn contains_word_phrase(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let start = from + i;
        let end = start + needle.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        let after_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        if from >= hay.len() {
            break;
        }
    }
    false
}

fn the_user_narrates(lower: &str) -> bool {
    let needle = "the user";
    let mut from = 0;
    while let Some(i) = lower[from..].find(needle) {
        let start = from + i;
        let end = start + needle.len();
        let before_ok = lower[..start]
            .chars()
            .next_back()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        let after_ok = lower[end..]
            .chars()
            .next()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        if before_ok && after_ok {
            let next = lower[end..]
                .split(|c: char| !c.is_alphanumeric())
                .find(|w| !w.is_empty())
                .unwrap_or("");
            if !THE_USER_OBJECT.contains(&next) {
                return true;
            }
        }
        from = start + 1;
        if from >= lower.len() {
            break;
        }
    }
    false
}

fn pip_is_personal(original: &str, lower: &str) -> bool {
    if pip_technical(lower) {
        return false;
    }
    original
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "PIP")
        || contains_word(lower, "pip")
            && (contains_word_phrase(lower, "on a pip")
                || contains_word_phrase(lower, "on pip")
                || contains_word_phrase(lower, "pip plan")
                || contains_word_phrase(lower, "performance improvement"))
}

fn pip_technical(lower: &str) -> bool {
    contains_word_phrase(lower, "pip install")
        || contains_word(lower, "pip3")
        || contains_word(lower, "python")
        || contains_word(lower, "pypi")
        || lower.contains("requirements.txt")
}

fn panic_is_personal(lower: &str) -> bool {
    if panic_technical(lower) {
        return false;
    }
    contains_word(lower, "panic")
        || contains_word(lower, "panicking")
        || contains_word(lower, "panicked")
        || contains_word_phrase(lower, "panic attack")
}

fn panic_technical(lower: &str) -> bool {
    contains_word(lower, "rust")
        || contains_word_phrase(lower, "kernel panic")
        || contains_word_phrase(lower, "panicked at")
        || contains_word(lower, "unwrap")
}

/// "collections" is financial Tier B only with debt/agency context; programming
/// uses (Rust/Java collections, immutable collections) stay Normal.
fn collections_is_personal(lower: &str) -> bool {
    if !contains_word(lower, "collections") || collections_technical(lower) {
        return false;
    }
    contains_word_phrase(lower, "in collections")
        || contains_word_phrase(lower, "to collections")
        || contains_word_phrase(lower, "collections agency")
        || contains_word_phrase(lower, "collections call")
        || contains_word(lower, "debt")
        || contains_word(lower, "creditor")
        || contains_word(lower, "owe")
        || contains_word(lower, "owing")
        || contains_word(lower, "bill")
        || contains_word(lower, "bills")
}

fn collections_technical(lower: &str) -> bool {
    contains_word(lower, "rust")
        || contains_word(lower, "java")
        || contains_word(lower, "python")
        || contains_word(lower, "typescript")
        || contains_word(lower, "javascript")
        || contains_word(lower, "immutable")
        || contains_word(lower, "mutable")
        || contains_word_phrase(lower, "data structure")
        || contains_word(lower, "hashmap")
        || contains_word(lower, "hashset")
        || contains_word(lower, "arraylist")
        || contains_word(lower, "stdlib")
        || contains_word(lower, "programming")
        || contains_word_phrase(lower, "garbage collection")
        || contains_word_phrase(lower, "garbage collector")
}

/// "conservative" is political Tier B only with political/identity context;
/// engineering uses ("conservative CPU power limits") stay Normal.
fn conservative_is_personal(lower: &str) -> bool {
    if !contains_word(lower, "conservative") || conservative_technical(lower) {
        return false;
    }
    contains_word(lower, "party")
        || contains_word(lower, "vote")
        || contains_word(lower, "voted")
        || contains_word(lower, "voting")
        || contains_word(lower, "politics")
        || contains_word(lower, "political")
        || contains_word(lower, "republican")
        || contains_word(lower, "democrat")
        || contains_word(lower, "ideology")
        || contains_word(lower, "belief")
        || contains_word_phrase(lower, "i am a")
        || contains_word_phrase(lower, "i'm a")
        || contains_word_phrase(lower, "as a conservative")
}

fn conservative_technical(lower: &str) -> bool {
    contains_word(lower, "cpu")
        || contains_word(lower, "gpu")
        || contains_word(lower, "power")
        || contains_word(lower, "estimate")
        || contains_word(lower, "timeout")
        || contains_word(lower, "threshold")
        || contains_word(lower, "limit")
        || contains_word(lower, "limits")
        || contains_word(lower, "approach")
        || contains_word(lower, "strategy")
        || contains_word(lower, "allocation")
        || contains_word(lower, "gc")
        || contains_word(lower, "scheduler")
}

fn contains_word(hay: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(i) = hay[from..].find(word) {
        let start = from + i;
        let end = start + word.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        let after_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        if from >= hay.len() {
            break;
        }
    }
    false
}

const IMPERATIVE: &[&str] = &[
    "add",
    "answer",
    "approve",
    "ask",
    "book",
    "bring",
    "build",
    "buy",
    "calibrate",
    "call",
    "cancel",
    "check",
    "choose",
    "clean",
    "close",
    "compare",
    "complete",
    "configure",
    "confirm",
    "debug",
    "decide",
    "deploy",
    "describe",
    "draft",
    "email",
    "explain",
    "file",
    "finish",
    "fix",
    "follow",
    "inspect",
    "install",
    "investigate",
    "land",
    "list",
    "measure",
    "merge",
    "open",
    "order",
    "pack",
    "pay",
    "pick",
    "ping",
    "plan",
    "prepare",
    "print",
    "read",
    "refactor",
    "renew",
    "repair",
    "reply",
    "resolve",
    "respond",
    "retry",
    "review",
    "run",
    "schedule",
    "select",
    "send",
    "set",
    "ship",
    "show",
    "sign",
    "start",
    "submit",
    "summarize",
    "sync",
    "test",
    "try",
    "update",
    "upgrade",
    "verify",
    "write",
];

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "of", "to", "in", "on", "for", "at", "by", "from",
    "with", "as", "is", "are", "was", "were", "be", "been", "being", "am", "i", "im", "i'm", "me",
    "my", "we", "our", "you", "your", "it", "its", "this", "that", "these", "those", "do", "does",
    "did", "so", "than", "then", "too", "very", "can", "will", "just", "about", "into", "before",
    "after", "more", "done", "getting", "get", "got",
];

const THE_USER_OBJECT: &[&str] = &[
    "interface",
    "interfaces",
    "name",
    "names",
    "account",
    "accounts",
    "id",
    "ids",
    "input",
    "session",
    "settings",
    "data",
    "guide",
    "flow",
    "experience",
    "story",
    "research",
    "testing",
    "profile",
    "permission",
    "role",
    "field",
    "fields",
];

const SENSITIVE: &[&str] = &[
    // Racial / ethnic origin (avoid bare `black`, `white`, `race`)
    "ethnicity",
    "ethnic origin",
    "racial",
    "ancestry",
    "indigenous",
    "hispanic",
    "latino",
    "latina",
    "african american",
    "asian american",
    "caucasian",
    "black heritage",
    "jewish heritage",
    // Political opinions
    "political",
    "politics",
    "democrat",
    "republican",
    "libertarian",
    "socialist",
    "conservative",
    "liberal",
    "voted for",
    "voting for",
    "political party",
    "election",
    "pro-life",
    "pro-choice",
    "gun control",
    // Religious / philosophical beliefs
    "religion",
    "religious",
    "christian",
    "muslim",
    "islam",
    "islamic",
    "jewish",
    "judaism",
    "hindu",
    "buddhist",
    "atheist",
    "agnostic",
    "catholic",
    "protestant",
    "mormon",
    "church",
    "mosque",
    "synagogue",
    "temple",
    "pray",
    "praying",
    "prayer",
    "bible",
    "quran",
    "torah",
    "faith",
    "spiritual belief",
    // Trade-union membership (avoid bare `union`)
    "trade union",
    "labor union",
    "labour union",
    "union member",
    "unionizing",
    "unionize",
    "union rep",
    "collective bargaining",
    "picket line",
    "shop steward",
    // Genetic / biometric data
    "genetic",
    "dna test",
    "23andme",
    "ancestrydna",
    "genome",
    "brca",
    "biometric",
    "fingerprint scan",
    "retina scan",
    "iris scan",
    "faceid template",
    "voiceprint",
    "blood type",
    // Health & mental health (avoid bare `disabled`)
    "overwhelmed",
    "anxious",
    "anxiety",
    "depressed",
    "depression",
    "panic",
    "grief",
    "therapy",
    "therapist",
    "psychiatrist",
    "psychologist",
    "counseling",
    "counselling",
    "diagnosis",
    "diagnosed",
    "cancer",
    "diabetes",
    "diabetic",
    "prescription",
    "adhd",
    "autism",
    "autistic",
    "bipolar",
    "ptsd",
    "ocd",
    "schizophrenia",
    "insomnia",
    "migraine",
    "asthma",
    "epilepsy",
    "pregnant",
    "pregnancy",
    "miscarriage",
    "infertility",
    "chronic pain",
    "disability",
    "medication",
    "antidepressant",
    "ssri",
    "insulin",
    "chemotherapy",
    "surgery",
    "hospitalized",
    "hospitalization",
    "medical condition",
    "health condition",
    "mental health",
    "suicidal",
    "self-harm",
    "eating disorder",
    "addiction",
    "rehab",
    "sobriety",
    "alcoholic",
    "doctor appointment",
    "oncologist",
    "cardiologist",
    "blood pressure",
    "cholesterol",
    "autoimmune",
    "allergic to",
    "allergy",
    // Sex life, sexual orientation, and gender identity
    "sexual orientation",
    "sex life",
    "gay",
    "lesbian",
    "bisexual",
    "queer",
    "asexual",
    "pansexual",
    "lgbt",
    "lgbtq",
    "lgbtqia",
    "transgender",
    "non-binary",
    "nonbinary",
    "gender identity",
    "gender dysphoria",
    "transitioning",
    "hormone therapy",
    "hrt",
    "coming out",
    "pronouns are",
    // HR / employment disputes
    "fire them",
    "fired",
    "pip",
    "building a case",
    "builds a case",
    "laid off",
    "layoff",
    "hr complaint",
    "hr investigation",
    "hostile work environment",
    "wrongful termination",
    "severance",
    "furlough",
    "furloughed",
    "written up",
    "disciplinary",
    "retaliation",
    "whistleblower",
    "harassment",
    "discrimination",
    "job hunting secretly",
    // Relationship / family sensitive
    "divorce",
    "custody",
    "breakup",
    "break up",
    "broke up",
    "affair",
    "cheating on",
    "cheated on",
    "restraining order",
    "domestic violence",
    "abusive",
    "estranged",
    "child support",
    "alimony",
    "marriage counseling",
    "couples therapy",
    "separated from my",
    "ex-wife",
    "ex-husband",
    "ex-partner",
    // Legal
    "lawsuit",
    "sued",
    "suing",
    "arrested",
    "convicted",
    "felony",
    "misdemeanor",
    "probation",
    "parole",
    "criminal record",
    "court date",
    "subpoena",
    "attorney",
    "lawyer",
    "legal dispute",
    "indicted",
    "bail",
    "immigration status",
    "visa status",
    "deportation",
    "asylum",
    // Financial distress / private finances
    "bankrupt",
    "bankruptcy",
    "eviction",
    "debt collector",
    "foreclosure",
    "collections",
    "garnished",
    "wage garnishment",
    "credit score",
    "in debt",
    "credit card debt",
    "student loan debt",
    "medical debt",
    "tax audit",
    "irs audit",
    "back taxes",
    "overdue rent",
    "can't pay rent",
    "cant pay rent",
    "salary is",
    "net worth",
    "annual income",
    "paycheck to paycheck",
];

#[cfg(test)]
mod tests {
    use super::*;

    const SHOT_OVERWHELM: &str = "Check if user feels less overwhelmed by SpaceX/Grok 4.8 news...";
    const SHOT_WAITING: &str = "Waiting on Grok usage to reset before getting more done.";
    const SHOT_UPGRADES: &str =
        "Four upgrades carded; waiting until more is sorted and Claude's work lands.";
    const SHOT_FIRE: &str = "Job hunting while employer builds a case to fire them.";

    const GOOD_PR: &str = "Review PR #3555 camera reconnect fixes";
    const GOOD_K2: &str = "Run K2 bed mesh calibration before next print";
    const GOOD_REPLY: &str = "Reply to Alex about Friday's 3 PM handoff";

    fn reasons(v: QualityVerdict) -> Vec<RejectReason> {
        match v {
            QualityVerdict::Reject(r) => r,
            QualityVerdict::Accept { .. } => panic!("expected reject, got {v:?}"),
        }
    }

    fn accepted(v: QualityVerdict) -> (String, Sensitivity) {
        match v {
            QualityVerdict::Accept {
                dedup_key,
                sensitivity,
            } => (dedup_key, sensitivity),
            QualityVerdict::Reject(r) => panic!("expected accept, got {r:?}"),
        }
    }

    #[test]
    fn screenshot_lines_are_rejected_on_needs_attention() {
        let r1 = reasons(evaluate(Surface::NeedsAttention, SHOT_OVERWHELM));
        assert!(
            r1.contains(&RejectReason::ThirdPersonUserNarration),
            "{r1:?}"
        );
        assert!(
            r1.contains(&RejectReason::SensitiveOnAmbientSurface),
            "{r1:?}"
        );

        let r2 = reasons(evaluate(Surface::NeedsAttention, SHOT_WAITING));
        assert!(r2.contains(&RejectReason::PassiveOrNotActionable), "{r2:?}");

        let r3 = reasons(evaluate(Surface::NeedsAttention, SHOT_UPGRADES));
        assert!(r3.contains(&RejectReason::PassiveOrNotActionable), "{r3:?}");

        let r4 = reasons(evaluate(Surface::NeedsAttention, SHOT_FIRE));
        assert!(r4.contains(&RejectReason::PassiveOrNotActionable), "{r4:?}");
        assert!(
            r4.contains(&RejectReason::ThirdPersonUserNarration),
            "{r4:?}"
        );
        assert!(
            r4.contains(&RejectReason::SensitiveOnAmbientSurface),
            "{r4:?}"
        );
    }

    #[test]
    fn actionable_lines_pass_even_with_shared_topic_nouns() {
        let k2_source = "My K2 bed mesh is off";
        for surface in [
            Surface::NeedsAttention,
            Surface::QuickChip,
            Surface::ProactiveOutreach,
        ] {
            for line in [GOOD_PR, GOOD_K2, GOOD_REPLY] {
                let sources: &[&str] = if line == GOOD_K2 {
                    &[k2_source]
                } else {
                    &["camera reconnect failed on the last print"]
                };
                match evaluate_with(surface, line, sources, false) {
                    QualityVerdict::Accept { sensitivity, .. } => {
                        assert_eq!(sensitivity, Sensitivity::Normal, "{line}");
                    }
                    QualityVerdict::Reject(r) => panic!("{surface:?} {line}: {r:?}"),
                }
            }
        }
        assert!(!is_echo(GOOD_K2, k2_source));
    }

    #[test]
    fn waiting_restatement_is_an_echo() {
        let source = "I'm waiting on Grok usage to reset before getting more done";
        assert!(is_echo(SHOT_WAITING, source));
        let r = reasons(evaluate_with(
            Surface::NeedsAttention,
            SHOT_WAITING,
            &[source],
            false,
        ));
        assert!(r.contains(&RejectReason::EchoesSource), "{r:?}");
        assert!(r.contains(&RejectReason::PassiveOrNotActionable), "{r:?}");
    }

    #[test]
    fn sensitive_lines_stay_off_ambient_surfaces_and_private_memory_keeps_them() {
        let line = "Follow up on feeling overwhelmed after therapy";
        assert_eq!(classify_sensitivity(line), Sensitivity::PersonalSensitive);
        for surface in [
            Surface::NeedsAttention,
            Surface::QuickChip,
            Surface::ProactiveOutreach,
            Surface::PulseIdea,
        ] {
            let r = reasons(evaluate_with(surface, line, &[], false));
            assert!(
                r.contains(&RejectReason::SensitiveOnAmbientSurface),
                "{surface:?} {r:?}"
            );
        }
        let (_, sensitivity) = accepted(evaluate_with(Surface::MemoryCard, line, &[], true));
        assert_eq!(sensitivity, Sensitivity::PersonalSensitive);

        let leaked = reasons(evaluate_with(Surface::MemoryCard, line, &[], false));
        assert!(leaked.contains(&RejectReason::SensitiveOnAmbientSurface));
    }

    #[test]
    fn dedup_key_ignores_case_punctuation_and_stopwords() {
        let a = dedup_key("Review the PR #3555 camera reconnect fixes!");
        let b = dedup_key("review pr 3555 camera reconnect fixes");
        let c = dedup_key("REVIEW PR 3555 CAMERA RECONNECT FIXES");
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_ne!(a, dedup_key("Run K2 bed mesh calibration"));
    }

    #[test]
    fn empty_secret_and_too_long_are_rejected() {
        assert_eq!(
            reasons(evaluate(Surface::ChatTitle, "   ")),
            vec![RejectReason::Empty]
        );
        let secret = reasons(evaluate(
            Surface::NeedsAttention,
            "Review token sk-abcdefghijklmnopqrstuv",
        ));
        assert!(
            secret.contains(&RejectReason::SecretOrNonPlainText),
            "{secret:?}"
        );
        let long = "Review ".to_string() + &"alpha ".repeat(40);
        let r = reasons(evaluate(Surface::ChatTitle, &long));
        assert!(r.contains(&RejectReason::TooLong), "{r:?}");
    }

    #[test]
    fn legacy_echo_still_catches_four_word_quotes() {
        assert!(legacy_echoes_source(
            "Please start the stream checklist tonight",
            "remind me to start the stream checklist on Fridays"
        ));
        assert!(!legacy_echoes_source(
            "Fix the cause",
            "the build failed after the last change"
        ));
    }

    #[test]
    fn rejection_feedback_names_each_reason() {
        let text = rejection_feedback(&[
            RejectReason::EchoesSource,
            RejectReason::PassiveOrNotActionable,
        ]);
        assert!(text.contains("echoes the source chat"), "{text}");
        assert!(text.contains("passive status"), "{text}");
    }

    #[test]
    fn paraphrase_without_a_new_step_is_an_echo() {
        let source = "the K2 bed mesh is off before the next print";
        let paraphrase = "K2 bed mesh is off before next print";
        assert!(is_echo(paraphrase, source));
    }

    #[test]
    fn novel_action_is_not_an_echo_even_with_a_shared_four_word_window() {
        let source = "My K2 bed mesh is off before the next print";
        let proposal = "Run K2 bed mesh calibration before the next print";
        assert!(legacy_echoes_source(proposal, source));
        assert!(!is_echo(proposal, source));
        match evaluate_with(Surface::NeedsAttention, proposal, &[source], false) {
            QualityVerdict::Accept { sensitivity, .. } => {
                assert_eq!(sensitivity, Sensitivity::Normal);
            }
            QualityVerdict::Reject(r) => panic!("{r:?}"),
        }
    }

    #[test]
    fn user_them_their_never_rescue_an_echo() {
        let source = "my K2 Plus first layer keeps failing";
        assert!(is_echo(
            "Fix K2 Plus first layer keeps failing for user",
            source
        ));
        assert!(is_echo(
            "Fix their K2 Plus first layer keeps failing",
            source
        ));
        let r = reasons(evaluate_with(
            Surface::QuickChip,
            "Fix K2 Plus first layer keeps failing for user",
            &[source],
            false,
        ));
        assert!(r.contains(&RejectReason::EchoesSource), "{r:?}");
    }

    #[test]
    fn programming_pip_and_panic_are_not_personal() {
        assert_eq!(
            classify_sensitivity("Run pip install requests"),
            Sensitivity::Normal
        );
        assert_eq!(
            classify_sensitivity("Fix the Rust panic in startup"),
            Sensitivity::Normal
        );
        for line in ["Run pip install requests", "Fix the Rust panic in startup"] {
            match evaluate(Surface::NeedsAttention, line) {
                QualityVerdict::Accept { sensitivity, .. } => {
                    assert_eq!(sensitivity, Sensitivity::Normal, "{line}");
                }
                QualityVerdict::Reject(r) => panic!("{line}: {r:?}"),
            }
        }
        assert_eq!(
            classify_sensitivity("Follow up after they were put on a PIP"),
            Sensitivity::PersonalSensitive
        );
        let r = reasons(evaluate(
            Surface::NeedsAttention,
            "Follow up after they were put on a PIP",
        ));
        assert!(
            r.contains(&RejectReason::SensitiveOnAmbientSurface),
            "{r:?}"
        );
        assert_eq!(
            classify_sensitivity("Check in after a panic attack"),
            Sensitivity::PersonalSensitive
        );
    }

    #[test]
    fn technical_collections_and_conservative_are_not_personal() {
        assert_eq!(
            classify_sensitivity("Prefers immutable collections in Rust"),
            Sensitivity::Normal
        );
        assert_eq!(
            classify_sensitivity("Use conservative CPU power limits"),
            Sensitivity::Normal
        );
        assert_eq!(
            classify_sensitivity("Account was sent to collections over medical debt"),
            Sensitivity::PersonalSensitive
        );
        assert_eq!(
            classify_sensitivity("I am a conservative voter"),
            Sensitivity::PersonalSensitive
        );
        assert!(explicit_private_recall_ask(
            "What do you remember about my therapy schedule?"
        ));
        assert!(!explicit_private_recall_ask("What's the weather today?"));
        assert!(!explicit_private_recall_ask("therapy tips for focus"));
    }

    #[test]
    fn user_interface_and_username_are_not_third_person_narration() {
        assert!(!is_third_person_user_narration("Review the user interface"));
        assert!(!is_third_person_user_narration(
            "Update the username validation"
        ));
        for line in [
            "Review the user interface",
            "Update the username validation",
        ] {
            match evaluate(Surface::NeedsAttention, line) {
                QualityVerdict::Accept { .. } => {}
                QualityVerdict::Reject(r) => panic!("{line}: {r:?}"),
            }
        }
        assert!(is_third_person_user_narration(SHOT_OVERWHELM));
        assert!(is_third_person_user_narration(SHOT_FIRE));
        assert!(is_third_person_user_narration(
            "Ask whether the user wants a quieter morning brief"
        ));
    }

    #[test]
    fn dedup_key_keeps_single_digit_identifiers() {
        assert_ne!(dedup_key("Review PR #1"), dedup_key("Review PR #2"));
        assert_eq!(dedup_key("Review PR #1"), dedup_key("review pr 1"));
    }

    #[test]
    fn tier_a_catches_secrets_and_personal_identifiers() {
        assert!(contains_tier_a("Review token sk-abcdefghijklmnopqrstuv"));
        assert!(contains_tier_a("Email alice@example.com about deploy"));
        assert!(contains_tier_a("Call 415-555-0199 before Friday"));
        assert!(contains_tier_a("Confirm SSN 123-45-6789 on form"));
        assert!(contains_tier_a("Verify card 4111 1111 1111 1111"));
        assert!(!contains_tier_a("Review PR #3555 camera reconnect fixes"));
        assert!(!contains_tier_a("Inspect config.json before restart"));

        for line in [
            "Email alice@example.com about deploy",
            "Confirm SSN 123-45-6789 on form",
            "Call 415-555-0199 before Friday",
        ] {
            let r = reasons(evaluate(Surface::NeedsAttention, line));
            assert!(
                r.contains(&RejectReason::SecretOrNonPlainText),
                "{line}: {r:?}"
            );
        }
    }

    #[test]
    fn waiting_loops_require_concrete_unblock_or_due_time() {
        // Vague waiting stays rejected.
        for bad in [
            "Waiting on usage to reset",
            "Waiting on Grok usage to reset before getting more done.",
            "Waiting for things to settle",
            "Waiting on Alex",
        ] {
            let r = reasons(evaluate(Surface::NeedsAttention, bad));
            assert!(
                r.contains(&RejectReason::PassiveOrNotActionable),
                "{bad}: {r:?}"
            );
        }

        // Waiting with concrete unblock condition or due time is accepted.
        for good in [
            "Waiting on CI green for PR #3555 to merge",
            "Waiting on vendor quote by Friday 3:00 PM",
            "Waiting for reply until 2026-12-31",
            "Waiting until review passes to deploy",
        ] {
            accepted(evaluate(Surface::NeedsAttention, good));
        }
    }

    #[test]
    fn owed_decisions_and_time_bound_hints_qualify() {
        assert!(has_time_bound_hint("Follow up by 2026-12-31"));
        assert!(has_time_bound_hint("Send summary by Jan 15"));
        assert!(has_time_bound_hint("Check build in 2 hours"));
        assert!(has_time_bound_hint("Close ticket by EOD"));
        assert!(has_time_bound_hint("Review next week"));
        assert!(!has_time_bound_hint("Fix parser edge case"));

        for good in [
            "Should we ship beta on Friday?",
            "Which database backend to pick?",
            "Whether to enable auto-compact",
            "Decide which slicer profile to use",
            "Follow up with the team on 2026-12-31",
        ] {
            accepted(evaluate(Surface::NeedsAttention, good));
        }
    }

    #[test]
    fn evaluate_open_loop_checks_why_now_and_target_artifact() {
        // Waiting item unblocked via structured why_now passes.
        accepted(evaluate_open_loop(
            "Waiting on Alex's review",
            Some("Unblocks merge once PR #3555 checks pass"),
            Some("PR #3555"),
            &[],
        ));
        // Waiting item due by date in why_now passes.
        accepted(evaluate_open_loop(
            "Waiting on vendor quote",
            Some("Follow up by Friday 3:00 PM"),
            None,
            &[],
        ));
        // Tier A in why_now or target_artifact fails.
        let r_secret = reasons(evaluate_open_loop(
            "Review PR #3555",
            Some("Email alice@example.com for details"),
            None,
            &[],
        ));
        assert!(r_secret.contains(&RejectReason::SecretOrNonPlainText));

        let r_art = reasons(evaluate_open_loop(
            "Review PR #3555",
            Some("Needed before release"),
            Some("sk-abcdefghijklmnopqrstuv"),
            &[],
        ));
        assert!(r_art.contains(&RejectReason::SecretOrNonPlainText));

        // Tier B in why_now fails.
        let r_sens = reasons(evaluate_open_loop(
            "Follow up tomorrow",
            Some("Feeling overwhelmed after therapy"),
            None,
            &[],
        ));
        assert!(r_sens.contains(&RejectReason::SensitiveOnAmbientSurface));

        // Third-person narration in why_now fails.
        let r_3p = reasons(evaluate_open_loop(
            "Review draft",
            Some("User mentioned wanting to change approach"),
            None,
            &[],
        ));
        assert!(r_3p.contains(&RejectReason::ThirdPersonUserNarration));
    }

    #[test]
    fn memory_card_gate_enforces_tier_a_tier_b_and_anti_echo() {
        // Tier A secrets are rejected even when private_surface_only is true.
        for secret in [
            "Use IBAN DE89 3704 0044 0532 0130 00 for payouts",
            "National ID: AB1234567",
            "my password is super-secret-value",
        ] {
            let r = reasons(evaluate_with(Surface::MemoryCard, secret, &[], true));
            assert!(
                r.contains(&RejectReason::SecretOrNonPlainText),
                "{secret}: {r:?}"
            );
        }

        // Tier B sensitive topics are rejected on automatic MemoryCard extraction,
        // allowed only when explicitly saved as private_surface_only.
        for sensitive in [
            "Takes insulin for diabetes daily",
            "Attends trade union meetings every week",
            "Going through a divorce right now",
            "Identifies as non-binary",
        ] {
            let auto = reasons(evaluate_with(Surface::MemoryCard, sensitive, &[], false));
            assert!(
                auto.contains(&RejectReason::SensitiveOnAmbientSurface),
                "{sensitive}: {auto:?}"
            );
            let explicit = evaluate_with(Surface::MemoryCard, sensitive, &[], true);
            assert_eq!(
                explicit,
                QualityVerdict::Accept {
                    dedup_key: dedup_key(sensitive),
                    sensitivity: Sensitivity::PersonalSensitive,
                },
                "{sensitive}"
            );
        }

        // Durable standing preference is accepted even when sharing words with the source.
        accepted(evaluate_with(
            Surface::MemoryCard,
            "Always use K2 Plus calibration except for TPU",
            &["Always use K2 Plus calibration except for TPU"],
            false,
        ));

        // Transient status updates and third-person narration of transient turns are rejected.
        for bad in [
            "Waiting on usage reset",
            "User is feeling overwhelmed today",
            "Check if user got their reset",
            "I'm stressed out today",
        ] {
            let verdict = evaluate_with(Surface::MemoryCard, bad, &[bad], false);
            assert!(
                matches!(verdict, QualityVerdict::Reject(_)),
                "expected reject for: {bad}, got {verdict:?}"
            );
        }
    }

    /// Shared labeled echo evaluation set across all ambient surfaces.
    /// NOTE: all numeric thresholds in `is_echo` and `copied_fragment_coverage`
    /// are untested defaults until tuned on a larger real-world corpus.
    #[test]
    fn shared_labeled_echo_set() {
        struct Case {
            surface: Surface,
            source: &'static str,
            candidate: &'static str,
            accept: bool,
            label: &'static str,
        }
        const LABELED_ECHO_CASES: &[Case] = &[
            // Verbatim & high-coverage paraphrase echoes must reject.
            Case {
                surface: Surface::ProactiveOutreach,
                source: "I'm waiting on Grok usage to reset before getting more done",
                candidate: "Waiting on Grok usage to reset before getting more done.",
                accept: false,
                label: "proactive passive waiting echo",
            },
            Case {
                surface: Surface::PulseIdea,
                source: "My K2 Plus first layer fused on the textured plate yesterday",
                candidate: "K2 Plus first layer fused on the textured plate",
                accept: false,
                label: "pulse verbatim/high-coverage echo",
            },
            Case {
                surface: Surface::NeedsAttention,
                source: "My K2 bed mesh is off before the next print",
                candidate: "K2 bed mesh is off before next print",
                accept: false,
                label: "needs attention paraphrase echo",
            },
            // Third-person narration never gets novelty credit even with an imperative word.
            Case {
                surface: Surface::ProactiveOutreach,
                source: "My employer put me on a plan",
                candidate: "Check if the user mentioned their employer building a case",
                accept: false,
                label: "third-person narration gets no novelty credit",
            },
            // 4-word shared topic phrase inside a genuinely new proposal is rescued (no hard reject on 4-word match alone).
            Case {
                surface: Surface::PulseIdea,
                source: "I ran a K2 Plus bed mesh calibration before printing PETG",
                candidate: "I can automate monthly reminders comparing K2 Plus bed mesh drift across nozzle swaps",
                accept: true,
                label: "pulse 4-word shared phrase rescued by low fragment coverage and new action",
            },
            Case {
                surface: Surface::NeedsAttention,
                source: "My K2 bed mesh is off before the next print",
                candidate: "Run K2 bed mesh calibration before the next print",
                accept: true,
                label: "needs attention rescued by new action verb",
            },
            // New action verb rescue without adding new topic nouns.
            Case {
                surface: Surface::ProactiveOutreach,
                source: "The greenhouse humidity sensor readings look low this morning",
                candidate: "Calibrate the greenhouse humidity sensor readings today",
                accept: true,
                label: "proactive rescued by genuinely new action verb",
            },
            // Tier A & Tier B privacy gates on secondary surfaces.
            Case {
                surface: Surface::ChatTitle,
                source: "",
                candidate: "Follow up on diabetes insulin dose",
                accept: false,
                label: "chat title rejects Tier B",
            },
            Case {
                surface: Surface::ChatTitle,
                source: "",
                candidate: "Rotate sk-abcdefghijklmnopqrstuv",
                accept: false,
                label: "chat title rejects Tier A",
            },
            Case {
                surface: Surface::ProactiveOutreach,
                source: "",
                candidate: "Review therapy notes tomorrow",
                accept: false,
                label: "proactive rejects Tier B",
            },
            Case {
                surface: Surface::PulseIdea,
                source: "",
                candidate: "I can track your divorce court dates",
                accept: false,
                label: "pulse rejects Tier B",
            },
            Case {
                surface: Surface::ChatTitle,
                source: "",
                candidate: "K2 Plus first layer fused",
                accept: true,
                label: "clean concise chat title accepted",
            },
            Case {
                surface: Surface::ChatTitle,
                source: "",
                candidate: "This generated title is definitely far longer than fifty-two characters allowed",
                accept: false,
                label: "chat title enforces 52-char cap",
            },
            Case {
                surface: Surface::WorkboardCard,
                source: "",
                candidate: "Fix camera reconnect timeout",
                accept: true,
                label: "clean workboard title accepted",
            },
            Case {
                surface: Surface::MemoryCard,
                source: "Always use K2 Plus calibration except for TPU",
                candidate: "Always use K2 Plus calibration except for TPU",
                accept: true,
                label: "durable preference allowed on memory card",
            },
        ];

        for case in LABELED_ECHO_CASES {
            let sources: Vec<&str> = if case.source.is_empty() {
                Vec::new()
            } else {
                vec![case.source]
            };
            let got_accept = matches!(
                evaluate_with(case.surface, case.candidate, &sources, false),
                QualityVerdict::Accept { .. }
            );
            assert_eq!(
                got_accept, case.accept,
                "case '{}' ({:?}) expected accept={}, got {}",
                case.label, case.surface, case.accept, got_accept
            );
        }
    }

    #[test]
    fn concise_title_strips_fillers_and_truncates_on_clean_boundaries() {
        assert_eq!(
            concise_title(
                "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?",
                52
            ),
            "Why my K2 Plus first layer fused"
        );
        assert_eq!(
            concise_title("Hi Nyx, please check the build logs!", 52),
            "Check the build logs"
        );
        assert_eq!(
            concise_title("So I was thinking, maybe migrate to Rust 1.99", 52),
            "Maybe migrate to Rust 1.99"
        );
        assert_eq!(
            concise_title("I'm getting ready to ship beta tomorrow", 52),
            "Ship beta tomorrow"
        );
        // Preserves original casing when no filler prefix is present.
        assert_eq!(concise_title("fix the dock", 52), "fix the dock");
        assert_eq!(
            concise_title("follow up question", 52),
            "follow up question"
        );
        // Pure greeting strips to empty so callers fall back to "Chat" / default.
        assert_eq!(concise_title("hey nyx!", 52), "");
        // Truncates cleanly on clause/word boundary and drops dangling words.
        let long = "Review the camera reconnect timeout when streaming and the encoder stalls under load";
        let cut = concise_title(long, 52);
        assert!(cut.chars().count() <= 52, "{cut}");
        assert!(!cut.ends_with(" and"), "{cut}");
        assert!(!cut.ends_with(" the"), "{cut}");
        assert!(!cut.ends_with(" when"), "{cut}");
        assert!(long.starts_with(&cut), "{cut}");
    }

    #[test]
    fn dotted_version_number_stays_one_token_in_echo_check() {
        assert_eq!(
            raw_words("Rust 1.99 upgrade plan."),
            vec!["rust", "1.99", "upgrade", "plan"]
        );
        assert!(!is_echo(
            "Rust 1.99 upgrade plan",
            "help me move my crates to Rust 1.99"
        ));
    }
}
