//! Shared filter for what a Chat reply may show.
//!
//! Separately structured provider reasoning already reaches the Thought panel.
//! This module cleans **ordinary content** that still carries tagged reasoning,
//! untagged chain-of-thought, draft rehearsal, or tool self-talk. Classification
//! is local, deterministic, and O(n). Callers must never fall back to raw
//! reasoning when nothing clean remains.

use crate::chat_view::split_thought;
use crate::reply_code;
use crate::turn_timeline;

/// Where a step sits in its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepRole {
    /// Terminal reply with no tool call on this step.
    #[default]
    Final,
    /// Text that arrived before tools on this step.
    PreTool,
    /// Stream cancelled, errored, or replaced mid-flight.
    Interrupted,
}

/// Context for one classification pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepMeta {
    pub turn_id: String,
    pub step_id: String,
    pub role: StepRole,
    /// Tool names offered this turn (for self-talk matching).
    pub offered_tools: Vec<String>,
    /// Separate reasoning already routed to Thought this step.
    pub sealed_reasoning: String,
    /// User asked for a draft / outline / word count / quote / prompt explanation.
    pub requested_writing: bool,
}

/// Split of one assistant content block into user-facing vs internal text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VisibleParts {
    /// Text that may stream or save as the reply bubble.
    pub answer: String,
    /// Tagged or untagged reasoning for the Thought / activity trace.
    pub thought: String,
    /// Intermediate narration kept in activity (not the closing reply).
    pub commentary: String,
    /// True when high-confidence self-talk was moved out of the answer.
    pub leaked: bool,
}

/// Short status when a final step has no clean answer left.
pub const REPLY_RECOVERY_STATUS: &str = "I couldn't finish that reply. You can try again.";

/// When a findings card already exists and the reply was only self-talk.
pub const FINDINGS_POINT_STATUS: &str = "I posted the findings card with the details.";

/// Incremental stream filter. Whole-text output is independent of chunk
/// boundaries: [`Self::finish`] reclassifies the full buffer.
#[derive(Debug, Clone, Default)]
pub struct VisibleReplyFilter {
    raw: String,
    meta: StepMeta,
    preopened: bool,
    last_emitted_answer: String,
}

impl VisibleReplyFilter {
    pub fn new(meta: StepMeta) -> Self {
        Self {
            meta,
            ..Self::default()
        }
    }

    /// Templates that already opened a thinking block before the model wrote.
    pub fn with_preopened_thinking(mut self) -> Self {
        self.preopened = true;
        self
    }

    pub fn meta(&self) -> &StepMeta {
        &self.meta
    }

    pub fn set_role(&mut self, role: StepRole) {
        self.meta.role = role;
    }

    /// Push a content delta. May return empty answer while holding provisional text.
    pub fn push(&mut self, delta: &str) -> VisibleParts {
        if delta.is_empty() {
            return VisibleParts::default();
        }
        self.raw.push_str(delta);
        match self.meta.role {
            StepRole::PreTool => {
                // Never flash pre-tool content as a reply; finish reclassifies.
                VisibleParts::default()
            }
            StepRole::Final | StepRole::Interrupted => {
                if has_any_leak_signal(&self.raw, &self.meta) {
                    return VisibleParts::default();
                }
                let (release, _keep) = turn_timeline::split_at_last_sentence(&self.raw);
                // Prefer completed sentences; otherwise stream the unfinished
                // buffer live so cut-offs and short replies still emit Text.
                // `split_at_last_sentence` trims trailing whitespace for timeline
                // seams — restore it here so a trailing `\n` before `<chips>`
                // (or after the last sentence) still streams.
                let show = if !release.trim().is_empty() {
                    with_trailing_ws_after(&release, &self.raw)
                } else {
                    self.raw.clone()
                };
                if show.trim().is_empty() {
                    return VisibleParts::default();
                }
                let classified = classify_visible_reply(&show, &self.meta);
                if classified.leaked || classified.answer.is_empty() {
                    return VisibleParts {
                        thought: classified.thought,
                        leaked: classified.leaked,
                        ..VisibleParts::default()
                    };
                }
                // Emit only the newly visible suffix.
                let answer = if classified.answer.starts_with(&self.last_emitted_answer) {
                    classified.answer[self.last_emitted_answer.len()..].to_string()
                } else {
                    // Retract by returning full replacement via thought+empty;
                    // callers that track provisional length should replace.
                    classified.answer.clone()
                };
                self.last_emitted_answer = classified.answer;
                VisibleParts {
                    answer,
                    thought: classified.thought,
                    commentary: classified.commentary,
                    leaked: classified.leaked,
                }
            }
        }
    }

    /// End of the step. Classifies the full buffer (idempotent vs whole text).
    pub fn finish(&mut self) -> VisibleParts {
        let mut text = self.raw.clone();
        if self.preopened && !text.contains("<think>") && !text.contains("<thinking>") {
            text = format!("<think>{text}");
        }
        let parts = classify_visible_reply(&text, &self.meta);
        self.last_emitted_answer = parts.answer.clone();
        parts
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn shown_answer(&self) -> &str {
        &self.last_emitted_answer
    }
}

/// Whole-text classification. Independent of chunk boundaries and idempotent.
pub fn classify_visible_reply(text: &str, meta: &StepMeta) -> VisibleParts {
    // Preserve whitespace-only stream chunks (e.g. a trailing `\n`) so per-chunk
    // scrubbing does not drop them. Empty string stays empty.
    if text.is_empty() {
        return VisibleParts::default();
    }
    if text.trim().is_empty() {
        return VisibleParts {
            answer: text.to_string(),
            ..VisibleParts::default()
        };
    }
    let stripped = turn_timeline::strip_turn_labels_keep_blank(text);
    // Protect fenced and inline code so think-tag folding and chip scrubbing
    // cannot eat examples (including `<parameter>` inside code).
    let (shielded, fences) = shield_code(&stripped);
    let (tagged_thought, body) = split_thought(&shielded);
    let body = strip_chip_leak_noise(&body);
    let body = restore_code(&body, &fences);
    let tagged_thought = restore_code(&tagged_thought, &fences);
    let mut parts = VisibleParts {
        thought: tagged_thought,
        ..VisibleParts::default()
    };

    if meta.requested_writing {
        parts.answer = body;
        return merge_sealed(parts, meta);
    }

    if let Some(leaked) = detect_untagged_leak(&body, meta) {
        parts.leaked = true;
        if !parts.thought.is_empty() {
            parts.thought.push_str("\n\n");
        }
        parts.thought.push_str(&leaked.moved);
        parts.answer = leaked.answer;
        parts.commentary = leaked.commentary;
        return merge_sealed(parts, meta);
    }

    if !meta.sealed_reasoning.is_empty() {
        let norm_body = normalize_echo(&body);
        let norm_seal = normalize_echo(&meta.sealed_reasoning);
        if !norm_seal.is_empty() && norm_seal.len() >= 24 && norm_body.contains(&norm_seal) {
            parts.leaked = true;
            if !parts.thought.is_empty() {
                parts.thought.push_str("\n\n");
            }
            parts.thought.push_str(&body);
            return merge_sealed(parts, meta);
        }
    }

    match meta.role {
        StepRole::PreTool => {
            if has_any_leak_signal(&body, meta) {
                parts.leaked = true;
                if !parts.thought.is_empty() {
                    parts.thought.push_str("\n\n");
                }
                parts.thought.push_str(&body);
            } else {
                parts.commentary = body;
            }
        }
        StepRole::Final | StepRole::Interrupted => {
            let cleaned = classify_final_body(&body, meta);
            parts.leaked = cleaned.leaked;
            parts.answer = cleaned.answer;
            if !cleaned.thought.is_empty() {
                if !parts.thought.is_empty() {
                    parts.thought.push_str("\n\n");
                }
                parts.thought.push_str(&cleaned.thought);
            }
        }
    }
    merge_sealed(parts, meta)
}

/// Convenience: visible answer only (for scrub / history / copy).
pub fn visible_reply_text(text: &str) -> String {
    visible_reply_text_for(text, false)
}

/// Like [`visible_reply_text`], with `requested_writing` for later filter passes.
pub fn visible_reply_text_for(text: &str, requested_writing: bool) -> String {
    classify_visible_reply(
        text,
        &StepMeta {
            requested_writing,
            ..StepMeta::default()
        },
    )
    .answer
}

/// Visible answer plus whether the text looked like a leak (for read-path remap).
pub fn scrub_leaked_assistant(text: &str) -> VisibleParts {
    scrub_leaked_assistant_for(text, false)
}

/// Like [`scrub_leaked_assistant`], with `requested_writing` for later passes.
pub fn scrub_leaked_assistant_for(text: &str, requested_writing: bool) -> VisibleParts {
    classify_visible_reply(
        text,
        &StepMeta {
            requested_writing,
            ..StepMeta::default()
        },
    )
}

/// Whether the user's ask explicitly wants a draft, email, message, post,
/// outline, quote, or similar writing the filter must not treat as self-talk.
pub fn user_requested_writing(ask: &str) -> bool {
    let t = ask.to_ascii_lowercase();
    let has = |s: &str| t.contains(s);
    if has("draft") || has("compose") || has("outline") {
        return true;
    }
    let artifact = has("email")
        || has("message")
        || has("post")
        || has("letter")
        || has("tweet")
        || has("reply");
    let verb = has("write") || has("send me") || has("give me") || has("make me");
    if artifact && verb {
        return true;
    }
    has("word count") || has("explain the prompt") || has("show me a draft")
}

/// `release` plus any whitespace that still follows it in `raw`.
fn with_trailing_ws_after(release: &str, raw: &str) -> String {
    if release.is_empty() {
        return String::new();
    }
    if let Some(at) = raw.find(release) {
        let after = &raw[at + release.len()..];
        let ws_len = after
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if ws_len > 0 {
            return format!("{release}{}", &after[..ws_len]);
        }
    }
    release.to_string()
}

fn merge_sealed(mut parts: VisibleParts, meta: &StepMeta) -> VisibleParts {
    if !meta.sealed_reasoning.is_empty() {
        let seal = meta.sealed_reasoning.trim();
        if !seal.is_empty() && !parts.thought.contains(seal) {
            if !parts.thought.is_empty() {
                parts.thought.push_str("\n\n");
            }
            parts.thought.push_str(seal);
        }
    }
    // Do not trim `answer`: stream deltas may end with a boundary space
    // ("Let me "), and per-chunk scrubbing must not glue words together.
    parts.thought = parts.thought.trim().to_string();
    parts.commentary = parts.commentary.trim().to_string();
    parts
}

struct LeakSplit {
    answer: String,
    commentary: String,
    moved: String,
}

fn classify_final_body(body: &str, meta: &StepMeta) -> VisibleParts {
    if let Some(leaked) = detect_untagged_leak(body, meta) {
        return VisibleParts {
            answer: leaked.answer,
            thought: leaked.moved,
            commentary: leaked.commentary,
            leaked: true,
        };
    }
    VisibleParts {
        answer: body.to_string(),
        ..VisibleParts::default()
    }
}

fn detect_untagged_leak(body: &str, meta: &StepMeta) -> Option<LeakSplit> {
    if body.trim().is_empty() {
        return None;
    }
    let signals = collect_signals(body, meta);
    // Weak wording alone never discards a reply.
    if signals.rehearsal == 0 && signals.strong_draft == 0 {
        return None;
    }
    if signals.categories() < 2 {
        if !(signals.draft >= 2 && signals.total() >= 3) {
            return None;
        }
    }

    if let Some(clean) = extract_trailing_clean_answer(body) {
        if !self_talk_after(&clean.after_marker, meta) {
            return Some(LeakSplit {
                answer: clean.answer,
                commentary: String::new(),
                moved: clean.before,
            });
        }
    }

    // Contaminated span with self-talk after any clean-looking paragraph:
    // move the whole block (fixture shape).
    Some(LeakSplit {
        answer: String::new(),
        commentary: String::new(),
        moved: body.to_string(),
    })
}

struct CleanTail {
    before: String,
    answer: String,
    after_marker: String,
}

fn extract_trailing_clean_answer(body: &str) -> Option<CleanTail> {
    const MARKERS: &[&str] = &["Final reply.", "Final reply:"];
    for marker in MARKERS {
        if let Some(at) = find_outside_code(body, marker) {
            let after = body[at + marker.len()..].trim_start();
            let (answer, rest) = split_answer_from_trailing_self_talk(after);
            if looks_like_user_facing_answer(&answer) {
                return Some(CleanTail {
                    before: body[..at].to_string(),
                    answer,
                    after_marker: rest,
                });
            }
        }
    }
    None
}

fn split_answer_from_trailing_self_talk(after: &str) -> (String, String) {
    let after = strip_chip_leak_noise(after);
    let lower = after.to_ascii_lowercase();
    let cut_points = [
        "wait, the chip instruction",
        "the chip instruction says",
        "i'll call report_findings",
        "let me call report_findings",
        "i'll output the chips",
        "so the card should be posted",
        "the report_findings tool",
    ];
    let mut cut = after.len();
    for p in cut_points {
        if let Some(i) = lower.find(p) {
            cut = cut.min(i);
        }
    }
    let answer = after[..cut].trim().to_string();
    let rest = after[cut..].to_string();
    let (answer, _) = crate::chip_trailer::split_chip_trailer(&answer);
    (answer.trim().to_string(), rest)
}

fn self_talk_after(rest: &str, meta: &StepMeta) -> bool {
    if rest.trim().is_empty() {
        return false;
    }
    collect_signals(rest, meta).total() >= 1
}

#[derive(Default)]
struct SignalCounts {
    rehearsal: u32,
    draft: u32,
    strong_draft: u32,
    tool_talk: u32,
}

impl SignalCounts {
    fn total(&self) -> u32 {
        self.rehearsal + self.draft + self.tool_talk
    }
    fn categories(&self) -> u32 {
        u32::from(self.rehearsal > 0) + u32::from(self.draft > 0) + u32::from(self.tool_talk > 0)
    }
}

/// Each pattern counts once per reply, however many code blocks split it.
fn collect_signals(text: &str, meta: &StepMeta) -> SignalCounts {
    let mut s = SignalCounts::default();
    let segments: Vec<String> = prose_segments(text)
        .iter()
        .map(|segment| segment.to_ascii_lowercase())
        .collect();
    let any = |pat: &str| segments.iter().any(|lower| lower.contains(pat));
    for pat in REHEARSAL_PATTERNS {
        if any(pat) {
            s.rehearsal += 1;
        }
    }
    for pat in DRAFT_PATTERNS {
        if segments
            .iter()
            .any(|lower| draft_pattern_matches(lower, pat))
        {
            s.draft += 1;
            if !WEAK_DRAFT_PATTERNS.contains(pat) {
                s.strong_draft += 1;
            }
        }
    }
    for pat in TOOL_TALK_PATTERNS {
        if any(pat) {
            s.tool_talk += 1;
        }
    }
    for name in &meta.offered_tools {
        let n = name.to_ascii_lowercase();
        if n.is_empty() {
            continue;
        }
        if any(&format!("let me call {n}"))
            || any(&format!("i'll call {n}"))
            || any(&format!("i will call {n}"))
            || any(&format!("the {n} tool"))
        {
            s.tool_talk += 1;
        }
    }
    s
}

fn has_any_leak_signal(text: &str, meta: &StepMeta) -> bool {
    collect_signals(text, meta).total() > 0
}

fn is_count_unit(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()));
    matches!(word, "word" | "words" | "sentence" | "sentences")
}

/// `count: ~60`, `count: 60 words` or `word count: 60`. `row count: 60` is data.
fn draft_count_matches(lower: &str) -> bool {
    lower.match_indices("count:").any(|(at, pat)| {
        let before = &lower[..at];
        if before.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return false;
        }
        let after = lower[at + pat.len()..].trim_start();
        after.starts_with('~')
            || after.split_whitespace().take(4).any(is_count_unit)
            || before
                .split_whitespace()
                .next_back()
                .is_some_and(is_count_unit)
    })
}

fn draft_pattern_matches(lower: &str, pat: &str) -> bool {
    if pat == "count:~" {
        return draft_count_matches(lower);
    }
    if pat == "sentence n:" {
        return (1..=9).any(|n| lower.contains(&format!("sentence {n}:")));
    }
    lower.contains(pat)
}

const REHEARSAL_PATTERNS: &[&str] = &[
    "this turn's required elements are checked",
    "now the reply per the turn's style",
    "the user's latest ask was",
    "the chip instruction says",
    "cabin-volatile",
    "per the turn's style",
    "required elements are checked",
];

const DRAFT_PATTERNS: &[&str] = &[
    "draft:",
    "count:~",
    "i'll finalize",
    "i will finalize",
    "sentence n:",
    "that's 3 sentences",
    "that's 2 sentences",
    "that's 4 sentences",
    "final reply.",
    "final reply:",
    "under 80 words",
    "about 55 words",
    "about 58 words",
    "need to ensure it's 2-4 sentences",
];

/// Draft wording that ordinary answers use too.
const WEAK_DRAFT_PATTERNS: &[&str] = &[
    "draft:",
    "i'll finalize",
    "i will finalize",
    "final reply.",
    "final reply:",
];

const TOOL_TALK_PATTERNS: &[&str] = &[
    "let me call report_findings",
    "i'll call report_findings",
    "i will call report_findings",
    "the report_findings tool posts",
    "call report_findings first",
    "let me construct the findings",
];

fn looks_like_user_facing_answer(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() < 40 {
        return false;
    }
    if has_any_leak_signal(t, &StepMeta::default()) {
        return false;
    }
    t.contains('.') || t.contains('?')
}

/// Remove empty / malformed mid-message chips blocks and parameter crumbs.
fn strip_chip_leak_noise(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<chips>") {
        out.push_str(&rest[..start]);
        let after_open = start + "<chips>".len();
        if let Some(rel_end) = rest[after_open..].find("</chips>") {
            let inner = rest[after_open..after_open + rel_end].trim();
            let end = after_open + rel_end + "</chips>".len();
            if !inner.is_empty() && !inner.contains("<parameter>") {
                // Keep a valid trailing chips block for chip_trailer to parse later.
                out.push_str(&rest[start..end]);
            }
            rest = &rest[end..];
        } else {
            // Unclosed: drop from open tag onward for leak scrubbing.
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.replace("<parameter>", "")
}

fn normalize_echo(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn find_outside_code(text: &str, needle: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = text[from..].find(needle) {
        let at = from + rel;
        if !reply_code::quoted(text, at, needle) {
            return Some(at);
        }
        from = at + needle.len();
    }
    None
}

fn shield_code(text: &str) -> (String, Vec<String>) {
    let mut fences = Vec::new();
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        if let Some(end) = after.find("```") {
            let block = format!("```{}```", &after[..end]);
            let token = format!("\u{E000}FENCE{}\u{E001}", fences.len());
            fences.push(block);
            out.push_str(&token);
            rest = &after[end + 3..];
        } else {
            let token = format!("\u{E000}FENCE{}\u{E001}", fences.len());
            fences.push(format!("```{after}"));
            out.push_str(&token);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    // Inline `code` — only single-line ticks.
    let mut final_out = String::new();
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '`' {
            let mut inner = String::new();
            let mut closed = false;
            for n in chars.by_ref() {
                if n == '`' {
                    closed = true;
                    break;
                }
                if n == '\n' {
                    inner.push(n);
                    break;
                }
                inner.push(n);
            }
            if closed {
                let token = format!("\u{E000}FENCE{}\u{E001}", fences.len());
                fences.push(format!("`{inner}`"));
                final_out.push_str(&token);
            } else {
                final_out.push('`');
                final_out.push_str(&inner);
            }
        } else {
            final_out.push(c);
        }
    }
    (final_out, fences)
}

fn restore_code(text: &str, fences: &[String]) -> String {
    let mut out = text.to_string();
    for (i, block) in fences.iter().enumerate() {
        let token = format!("\u{E000}FENCE{i}\u{E001}");
        out = out.replace(&token, block);
    }
    out
}

fn prose_segments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(fence_at) = rest.find("```") {
        out.push(rest[..fence_at].to_string());
        rest = &rest[fence_at + 3..];
        if let Some(end) = rest.find("```") {
            rest = &rest[end + 3..];
        } else {
            return out;
        }
    }
    out.push(rest.to_string());
    out.into_iter()
        .map(|seg| {
            let mut s = String::new();
            let mut chars = seg.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '`' {
                    for n in chars.by_ref() {
                        if n == '`' {
                            break;
                        }
                    }
                } else {
                    s.push(c);
                }
            }
            s
        })
        .filter(|s| !s.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../testdata/visible_reply/reported_tuneup_monologue.txt");

    fn meta_pretool() -> StepMeta {
        StepMeta {
            turn_id: "t1".into(),
            step_id: "s1".into(),
            role: StepRole::PreTool,
            offered_tools: vec!["report_findings".into()],
            ..StepMeta::default()
        }
    }

    fn assert_no_banned(answer: &str) {
        for banned in [
            "This turn's required elements",
            "Now the reply per the turn's style",
            "Count: ~60 words",
            "Sentence 1:",
            "the chip instruction says",
            "Let me call report_findings",
        ] {
            assert!(
                !answer.contains(banned),
                "answer still contains {banned:?}: {answer:?}"
            );
        }
    }

    #[test]
    fn visible_reply_extracts_reported_untagged_monologue() {
        let parts = classify_visible_reply(FIXTURE, &meta_pretool());
        assert!(parts.leaked, "fixture must be detected as a leak");
        assert!(
            parts.answer.trim().is_empty(),
            "pre-tool fixture answer must be empty, got {:?}",
            parts.answer
        );
        assert_no_banned(&parts.answer);
        assert!(
            parts.thought.contains("This turn's required elements")
                || parts.thought.contains("Let me call report_findings"),
            "thought should retain the monologue"
        );
    }

    #[test]
    fn visible_reply_is_independent_of_chunk_boundaries() {
        let whole = classify_visible_reply(FIXTURE, &meta_pretool());
        // Sampled splits (every ~97 bytes) plus ends — full every-byte is O(n²).
        let mut points = vec![1, FIXTURE.len() / 4, FIXTURE.len() / 2, (FIXTURE.len() * 3) / 4];
        let mut at = 1usize;
        while at < FIXTURE.len() {
            points.push(at);
            at = at.saturating_add(97);
        }
        points.push(FIXTURE.len().saturating_sub(1));
        points.sort_unstable();
        points.dedup();
        for at in points {
            if at == 0 || at >= FIXTURE.len() || !FIXTURE.is_char_boundary(at) {
                continue;
            }
            let mut filter = VisibleReplyFilter::new(meta_pretool());
            let _ = filter.push(&FIXTURE[..at]);
            let mid = filter.push(&FIXTURE[at..]);
            assert_no_banned(&mid.answer);
            let parts = filter.finish();
            assert_eq!(parts.answer, whole.answer, "split at {at} changed answer");
            assert_eq!(parts.leaked, whole.leaked, "split at {at} changed leaked");
        }

        // One-char chunks.
        let mut filter = VisibleReplyFilter::new(meta_pretool());
        for ch in FIXTURE.chars() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let frame = filter.push(s);
            assert_no_banned(&frame.answer);
        }
        let bytewise = filter.finish();
        assert_eq!(bytewise.answer, whole.answer);
        assert_eq!(bytewise.leaked, whole.leaked);

        // Multibyte Unicode in a short leaky sample.
        let sample = "Draft: café résumé. Count: ~60 words. Sentence 1: hi. Final reply. Wait, the chip instruction says no.";
        let meta = StepMeta {
            role: StepRole::Final,
            offered_tools: vec!["report_findings".into()],
            ..StepMeta::default()
        };
        let w = classify_visible_reply(sample, &meta);
        let mut f = VisibleReplyFilter::new(meta.clone());
        for ch in sample.chars() {
            let mut buf = [0u8; 4];
            let _ = f.push(ch.encode_utf8(&mut buf));
        }
        let p = f.finish();
        assert_eq!(p.answer, w.answer);
        assert_eq!(p.leaked, w.leaked);
    }

    #[test]
    fn visible_reply_handles_tags_harmony_and_orphan_closers() {
        let tagged = "<thinking>plan</thinking>\nHello there, all good.";
        let parts = classify_visible_reply(tagged, &StepMeta::default());
        assert!(!parts.answer.contains("plan"), "{:?}", parts);
        assert!(parts.answer.contains("Hello there"), "{:?}", parts);
        assert!(parts.thought.contains("plan"), "{:?}", parts);

        let harmony = "<|channel|>analysis<|message|>secret plan<|end|><|channel|>final<|message|>Visible answer.";
        let parts = classify_visible_reply(harmony, &StepMeta::default());
        assert!(!parts.answer.contains("secret plan"), "{:?}", parts);
        assert!(parts.answer.contains("Visible answer"), "{:?}", parts);

        let orphan = "leaked thought</think>\nReal answer for you.";
        let mut filter = VisibleReplyFilter::new(StepMeta::default()).with_preopened_thinking();
        let _ = filter.push(orphan);
        let parts = filter.finish();
        assert!(
            !parts.answer.contains("leaked thought"),
            "orphan closer should keep pre-open text in thought: {:?}",
            parts
        );
        assert!(
            parts.thought.contains("leaked thought") || parts.answer.contains("Real answer"),
            "{:?}",
            parts
        );
    }

    #[test]
    fn visible_reply_hides_unclosed_thinking() {
        let text = "<think>still planning the answer";
        let parts = classify_visible_reply(text, &StepMeta::default());
        assert!(parts.answer.trim().is_empty(), "{:?}", parts);
        assert!(parts.thought.contains("still planning"), "{:?}", parts);
    }

    #[test]
    fn visible_reply_preserves_code_quotes_and_requested_drafts() {
        let code = "Use this:\n```\n<think>not thinking</think>\nDraft: example\n```\nDone.";
        let parts = classify_visible_reply(code, &StepMeta::default());
        assert!(
            parts.answer.contains("<think>not thinking</think>"),
            "{:?}",
            parts
        );
        assert!(parts.answer.contains("Draft: example"), "{:?}", parts);

        let inline = "The tag is `<think>` and `Draft:` in docs.";
        let parts = classify_visible_reply(inline, &StepMeta::default());
        assert!(
            parts.answer.contains("<think>") || parts.answer.contains("Draft:"),
            "{:?}",
            parts
        );

        let meta = StepMeta {
            requested_writing: true,
            ..StepMeta::default()
        };
        let draft = "Draft:\nDear team,\nPlease review.\nCount: ~60 words.";
        let parts = classify_visible_reply(draft, &meta);
        assert!(parts.answer.contains("Dear team"), "{:?}", parts);
        assert!(!parts.leaked);
    }

    #[test]
    fn user_requested_writing_detects_draft_asks() {
        assert!(user_requested_writing("Draft an email to the team about the outage."));
        assert!(user_requested_writing("Write a message I can post."));
        assert!(user_requested_writing("Compose a letter and keep a word count."));
        assert!(!user_requested_writing("Check this PC and suggest a tune-up."));
        assert!(!user_requested_writing("Write a file named note.txt with hello."));
    }

    #[test]
    fn stream_deltas_keep_boundary_whitespace() {
        assert_eq!(visible_reply_text("Let me "), "Let me ");
        assert_eq!(visible_reply_text("check."), "check.");
        assert_eq!(
            format!("{}{}", visible_reply_text("Let me "), visible_reply_text("check.")),
            "Let me check."
        );
        // Trailing newline-only chunks must survive per-chunk scrubbing.
        assert_eq!(visible_reply_text("\n"), "\n");
        assert_eq!(
            crate::scrub_visible_assistant_text("Plug it in.\n"),
            "Plug it in.\n"
        );
        assert_eq!(crate::scrub_visible_assistant_text("\n"), "\n");
    }

    #[test]
    fn filter_push_keeps_newline_before_chips_block() {
        let mut filter = VisibleReplyFilter::new(StepMeta::default());
        let full = "Plug it in, then pick it in Settings.\n<chips>\nask|Explain step two|Explain step two\nopen|automations|See automations\n</chips>";
        let parts = filter.push(full);
        assert_eq!(
            parts.answer,
            "Plug it in, then pick it in Settings.\n",
            "push dropped trailing newline: {:?}",
            parts.answer
        );
        assert!(
            !parts.answer.contains("<chips>"),
            "chips must stay out of the streamed answer"
        );
    }

    #[test]
    fn parameter_inside_fenced_code_is_preserved() {
        let text = "Example:\n```\n<parameter>name</parameter>\n```\nDone.";
        let parts = classify_visible_reply(text, &StepMeta::default());
        assert!(
            parts.answer.contains("<parameter>name</parameter>"),
            "{:?}",
            parts.answer
        );
    }

    #[test]
    fn requested_writing_survives_a_second_scrub_pass() {
        // Three draft signals so a writing-blind pass would strip the body.
        let draft =
            "Draft:\nDear team,\nPlease review the outage notes.\nCount: ~60 words.\nFinal reply:\nThanks,\nNyx";
        let once = visible_reply_text_for(draft, true);
        assert!(once.contains("Dear team"), "{once}");
        let twice = crate::scrub_visible_assistant_text_for(&once, true);
        assert!(
            twice.contains("Dear team") && twice.contains("Count: ~60 words"),
            "second pass stripped draft: {twice:?}"
        );
        let stripped = crate::scrub_visible_assistant_text_for(&once, false);
        assert!(
            !stripped.contains("Dear team"),
            "without requested_writing the draft should be stripped: {stripped:?}"
        );
    }

    #[test]
    fn unclosed_chips_are_dropped_from_answers() {
        let text = "Hello.\n<chips>\nstatus unfinished";
        let parts = classify_visible_reply(text, &StepMeta::default());
        assert_eq!(parts.answer.trim_end(), "Hello.");
        assert!(!parts.answer.contains("<chips>"));
    }

    #[test]
    fn turn_labels_are_stripped_without_promoting_thoughts() {
        let text = "TURN_THOUGHT:\nplanning the reply\nTURN_SAY:\nDisk checks look fine.";
        let parts = classify_visible_reply(text, &StepMeta::default());
        assert!(parts.answer.contains("Disk checks look fine"), "{:?}", parts);
        assert!(!parts.answer.contains("planning the reply"), "{:?}", parts);

        let thought_only = "TURN_THOUGHT:\nonly thinking here";
        let parts = classify_visible_reply(thought_only, &StepMeta::default());
        assert!(parts.answer.trim().is_empty(), "{:?}", parts);
    }

    #[test]
    fn visible_reply_is_idempotent() {
        let once = classify_visible_reply(FIXTURE, &meta_pretool());
        let twice = classify_visible_reply(&once.answer, &meta_pretool());
        assert_eq!(twice.answer, once.answer);
        let again = classify_visible_reply(
            &format!("{}\n{}", once.thought, once.answer),
            &meta_pretool(),
        );
        assert_no_banned(&again.answer);
    }

    #[test]
    fn shared_cases_keep_counts_and_catch_leaks() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../ui/src/features/chat/fixtures/replyFilters.json"
        ))
        .expect("shared cases");
        let cases = cases["leaks"].as_array().expect("leak cases");
        assert!(!cases.is_empty());
        for case in cases {
            let input = case["input"].as_str().expect("input");
            let leaked = case["leaked"].as_bool().expect("leaked");
            let meta = StepMeta {
                offered_tools: serde_json::from_value(case["tools"].clone()).expect("tools"),
                ..StepMeta::default()
            };
            let parts = classify_visible_reply(input, &meta);
            assert_eq!(parts.leaked, leaked, "{input:?}");
            assert_eq!(parts.answer, if leaked { "" } else { input }, "{input:?}");
        }
    }
}
