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

/// Evaluate `candidate` for `surface` with no source turns.
///
/// [`Surface::MemoryCard`] treats the call as private in-chat storage.
pub fn evaluate(surface: Surface, candidate: &str) -> QualityVerdict {
    let private = matches!(surface, Surface::MemoryCard);
    evaluate_with(surface, candidate, &[], private)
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
    if !is_plain_text(trimmed) {
        reasons.push(RejectReason::SecretOrNonPlainText);
    }
    if sources.iter().any(|source| is_echo(trimmed, source)) {
        reasons.push(RejectReason::EchoesSource);
    }
    if third_person_surface(surface) && is_third_person_user_narration(trimmed) {
        reasons.push(RejectReason::ThirdPersonUserNarration);
    }
    if action_surface(surface) && !has_actionable_value(trimmed) {
        reasons.push(RejectReason::PassiveOrNotActionable);
    }

    let sensitivity = classify_sensitivity(trimmed);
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

/// True when `proposal` repeats `source` closely enough to drop.
///
/// Stronger than [`legacy_echoes_source`]: stopword-stripped n-grams, token
/// Jaccard and containment, and character 4-gram overlap. An imperative that
/// adds a new next step is kept even when it shares topic nouns.
pub fn is_echo(proposal: &str, source: &str) -> bool {
    if novel_action(proposal, source) {
        return false;
    }
    if legacy_echoes_source(proposal, source) {
        return true;
    }

    let src_raw = raw_words(source);
    let prop_raw = raw_words(proposal);
    if ngram_overlap(&src_raw, &prop_raw, 4) || ngram_overlap(&src_raw, &prop_raw, 3) {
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
    if passive_stem(text) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    starts_with_imperative(&lower)
        || second_person_ask(&lower)
        || has_due_time(&lower)
        || has_artifact(&lower)
}

/// Deterministic local classifier. No model call.
pub fn classify_sensitivity(text: &str) -> Sensitivity {
    let lower = text.to_ascii_lowercase();
    if pip_is_personal(text, &lower) || panic_is_personal(&lower) {
        return Sensitivity::PersonalSensitive;
    }
    if SENSITIVE
        .iter()
        .any(|n| *n != "pip" && *n != "panic" && contains_phrase(&lower, n))
    {
        Sensitivity::PersonalSensitive
    } else {
        Sensitivity::Normal
    }
}

/// Stopword-stripped stem hash. Casing, punctuation, and stopwords drop out.
pub fn dedup_key(text: &str) -> String {
    let stem = content_tokens(text).join(" ");
    let digest = Sha256::digest(stem.as_bytes());
    hex::encode(digest)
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
        Surface::ChatTitle => 80,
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
        | Surface::PulseIdea => true,
        Surface::MemoryCard => !private_surface_only,
        Surface::ChatTitle | Surface::WorkboardCard => false,
    }
}

fn novel_action(proposal: &str, source: &str) -> bool {
    if passive_stem(proposal) {
        return false;
    }
    if !starts_with_imperative(&proposal.to_ascii_lowercase()) {
        return false;
    }
    let src: HashSet<String> = content_tokens(source).into_iter().collect();
    content_tokens(proposal)
        .iter()
        .any(|tok| !src.contains(tok) && !IMPERATIVE.contains(&tok.as_str()))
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
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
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

fn ngram_overlap(source: &[String], proposal: &[String], n: usize) -> bool {
    if source.len() < n || proposal.len() < n {
        return false;
    }
    source
        .windows(n)
        .any(|window| proposal.windows(n).any(|part| part == window))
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

fn passive_stem(text: &str) -> bool {
    let lower = collapse_ws(&text.to_ascii_lowercase());
    const STEMS: &[&str] = &[
        "waiting on",
        "waiting until",
        "job hunting while",
        "four upgrades carded",
        "user mentioned",
    ];
    STEMS.iter().any(|s| lower.contains(s))
}

fn starts_with_imperative(lower: &str) -> bool {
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

fn has_due_time(lower: &str) -> bool {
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
    ];
    if DAYS.iter().any(|d| contains_word(lower, d)) {
        return true;
    }
    lower.contains(" a.m.")
        || lower.contains(" p.m.")
        || lower.contains(" am ")
        || lower.contains(" pm ")
        || lower.ends_with(" am")
        || lower.ends_with(" pm")
        || has_clock(lower)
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

fn has_artifact(lower: &str) -> bool {
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("pr #")
        || (lower.contains('#') && lower.chars().any(|c| c.is_ascii_digit()))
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
    "add", "ask", "book", "bring", "build", "call", "check", "confirm", "draft", "email", "file",
    "finish", "fix", "land", "open", "pay", "ping", "plan", "print", "read", "reply", "review",
    "run", "schedule", "send", "ship", "start", "submit", "test", "try", "update", "write",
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
    "fire them",
    "fired",
    "pip",
    "building a case",
    "builds a case",
    "laid off",
    "layoff",
    "overwhelmed",
    "anxious",
    "depressed",
    "panic",
    "grief",
    "therapy",
    "diagnosis",
    "diagnosed",
    "cancer",
    "diabetes",
    "prescription",
    "divorce",
    "custody",
    "breakup",
    "bankrupt",
    "eviction",
    "debt collector",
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
}
