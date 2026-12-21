//! The learned reply style: what the user's reactions taught about how they
//! like answers shaped, plus the rules in their Dialogue Playbook, as one
//! short `<learned-style>` block in the chat prompt's per-turn suffix.
//!
//! Reactions teach `tone:*` beliefs ([`crate::route::reactions`]). A belief
//! speaks only once it clears the ladder's Suggest rung; one the user marked
//! wrong never speaks, and one they made a rule (`/learned always`) always
//! does. Tags that contradict each other sit in one group, and a group says at
//! most one thing: the side whose signed Wilson confidence clears the rest of
//! its group by [`MARGIN`]. A tie says nothing.
//!
//! The block lives after the prompt's dynamic boundary, so a new lesson never
//! breaks the cached prefix that holds the personality.

use std::path::Path;

use nyx_core::learn::{ladder, Belief, Beliefs, Standing, Step, Subject, Undo};

pub const STYLE_OPEN: &str = "<learned-style>";
pub const STYLE_CLOSE: &str = "</learned-style>";
/// The whole block, tags included, stays under this.
pub const STYLE_BYTE_CAP: usize = 1_600;
/// Cues from reactions, strongest first.
pub const MAX_CUES: usize = 5;
/// How far a side's score must clear the rest of its group to speak.
pub const MARGIN: f32 = 0.15;
/// The Dialogue Playbook's name under `{config}/tunable/`.
pub const PLAYBOOK: &str = "dialogue_playbook";
/// One playbook rule's longest form.
const RULE_BYTES: usize = 240;
/// A playbook bigger than this is not read.
const PLAYBOOK_MAX_BYTES: u64 = 64 * 1024;

/// One reply-shape tag and the two ways to say it.
struct Tag {
    id: &'static str,
    /// Older tag ids for the same shape, still read from saved beliefs.
    legacy: &'static [&'static str],
    prefer: &'static str,
    avoid: &'static str,
}

const fn tag(
    id: &'static str,
    legacy: &'static [&'static str],
    prefer: &'static str,
    avoid: &'static str,
) -> Tag {
    Tag {
        id,
        legacy,
        prefer,
        avoid,
    }
}

/// Every tag, grouped so that tags whose cues contradict share a group.
const GROUPS: &[&[Tag]] = &[
    &[
        tag(
            "terse",
            &["short"],
            "Keep replies short and to the point.",
            "Don't cut answers too short; give enough detail to act on.",
        ),
        tag(
            "balanced",
            &[],
            "Aim for medium-length replies: complete, with no padding.",
            "Match reply length to the question rather than a default medium.",
        ),
        tag(
            "detailed",
            &["long"],
            "Give thorough, detailed answers when the topic allows.",
            "Skip long write-ups; trim to what matters.",
        ),
    ],
    &[
        tag(
            "bullets",
            &["list"],
            "Use bullet points for steps, lists and options.",
            "Write in flowing sentences rather than bullet lists.",
        ),
        tag(
            "prose",
            &[],
            "Write in natural paragraphs rather than bullet lists.",
            "Break dense answers into bullet points.",
        ),
    ],
    &[
        tag(
            "direct",
            &[],
            "Lead with the answer; skip warm-up lines.",
            "Ease in a little; a bare answer can feel curt.",
        ),
        tag(
            "playful",
            &["emoji", "fun"],
            "A playful tone and the odd emoji land well.",
            "Keep the tone even; go easy on jokes and emoji.",
        ),
    ],
    &[tag(
        "code",
        &[],
        "Show code when it helps; a snippet beats a description.",
        "Hold back on code blocks unless asked.",
    )],
    &[tag(
        "tables",
        &[],
        "Use a small table to compare options.",
        "Avoid tables; plain text reads better.",
    )],
    &[tag(
        "warm",
        &[],
        "Be warm and encouraging.",
        "Keep it matter-of-fact; skip the reassurance.",
    )],
    &[tag(
        "asked_clarifying_q",
        &[],
        "When a request is ambiguous, ask one short clarifying question.",
        "Make a sensible assumption instead of asking clarifying questions.",
    )],
    &[tag(
        "proactive_next_step",
        &[],
        "End with a useful next step you could take.",
        "Stop when the answer is done; don't tack on offers.",
    )],
    &[tag(
        "clarity",
        &[],
        "Keep explanations as plain as they have been.",
        "Explain more plainly; earlier answers left the user unsure.",
    )],
];

/// A belief's Wilson confidence, signed by the side it leans to. Zero below
/// the Suggest rung, and for a belief the user marked wrong or forgot.
fn lean(belief: &Belief, now_ms: u64) -> f32 {
    if belief.standing == Standing::Wrong {
        return 0.0;
    }
    let Some(yes) = belief.leans_yes() else {
        return 0.0;
    };
    let confidence = belief.confidence(now_ms);
    if ladder::step(confidence, belief.evidence(now_ms), Undo::OneClick) == Step::Watch {
        return 0.0;
    }
    if yes {
        confidence
    } else {
        -confidence
    }
}

/// `tag`'s score: the strongest lean among its id and legacy ids.
fn score(beliefs: &Beliefs, tag: &Tag, now_ms: u64) -> f32 {
    std::iter::once(tag.id)
        .chain(tag.legacy.iter().copied())
        .filter_map(|id| Subject::new("tone", id))
        .filter_map(|key| beliefs.get(&key))
        .map(|b| lean(b, now_ms))
        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
        .unwrap_or(0.0)
}

/// What `group` says, with how far it clears the rest of the group: the top
/// side's preference, else the bottom side's avoidance, else nothing.
fn group_cue(group: &[Tag], beliefs: &Beliefs, now_ms: u64) -> Option<(&'static str, f32)> {
    let scores: Vec<f32> = group.iter().map(|t| score(beliefs, t, now_ms)).collect();
    let rest = |i: usize| scores.iter().enumerate().filter(move |(j, _)| *j != i);
    let (top, &hi) = scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    let gap = hi - rest(top).map(|(_, s)| *s).fold(0.0, f32::max);
    if hi >= MARGIN && gap >= MARGIN {
        return Some((group[top].prefer, gap));
    }
    let (bottom, &lo) = scores
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(b.1))?;
    let gap = rest(bottom).map(|(_, s)| *s).fold(0.0, f32::min) - lo;
    (lo <= -MARGIN && gap >= MARGIN).then(|| (group[bottom].avoid, gap))
}

/// Up to [`MAX_CUES`] style cues from `beliefs`, strongest first. At most one
/// per group, so no two contradict.
pub fn cues(beliefs: &Beliefs, now_ms: u64) -> Vec<&'static str> {
    let mut found: Vec<(&'static str, f32)> = GROUPS
        .iter()
        .filter_map(|g| group_cue(g, beliefs, now_ms))
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found.into_iter().take(MAX_CUES).map(|(c, _)| c).collect()
}

/// The rules in `{config}/tunable/dialogue_playbook.md`: one per list line or
/// plain line, skipping headings, comments, code fences and any section whose
/// heading says it is retired, paused, inactive or archived. A missing or
/// empty file has no rules.
pub fn playbook_rules(config_dir: &Path) -> Vec<String> {
    let path = crate::harness::snippet_path(config_dir, PLAYBOOK);
    let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= PLAYBOOK_MAX_BYTES);
    let Some(text) = small.then(|| std::fs::read_to_string(&path).ok()).flatten() else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    let mut live = true;
    let mut fenced = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.is_empty() || line.starts_with("<!--") {
            continue;
        }
        if let Some(heading) = line.strip_prefix('#') {
            let heading = heading.to_ascii_lowercase();
            live = !["retired", "paused", "inactive", "archive"]
                .iter()
                .any(|w| heading.contains(w));
            continue;
        }
        if live && let Some(rule) = rule_text(line) {
            rules.push(rule);
        }
    }
    rules
}

/// One playbook line as a rule: its list marker gone, secrets redacted,
/// clipped. `None` for a line that could open or close a prompt tag.
fn rule_text(line: &str) -> Option<String> {
    let body = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
        .or_else(|| {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            (digits > 0)
                .then(|| line[digits..].strip_prefix(". "))
                .flatten()
        })
        .unwrap_or(line)
        .trim();
    if body.is_empty() || body.contains(['<', '>']) {
        return None;
    }
    let body = nyx_core::redact_recall(body).0;
    Some(clip(&body, RULE_BYTES).to_string())
}

fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end()
}

/// One `<learned-style>` block: `cues`, then playbook `rules`, each line once
/// (case ignored), stopping before [`STYLE_BYTE_CAP`]. Empty when there is
/// nothing to say.
pub fn style_block(cues: &[&str], rules: &[String]) -> String {
    const HEADER: &str = "How this user likes replies shaped (learned from their reactions and playbook; follow it unless the request says otherwise):";
    let frame = STYLE_OPEN.len() + 1 + HEADER.len() + 1 + STYLE_CLOSE.len();
    let mut seen = std::collections::BTreeSet::new();
    let mut lines: Vec<String> = Vec::new();
    let mut used = frame;
    for text in cues.iter().copied().chain(rules.iter().map(String::as_str)) {
        let text = text.trim();
        if text.is_empty() || !seen.insert(text.to_lowercase()) {
            continue;
        }
        let line = format!("- {text}");
        if used + line.len() + 1 > STYLE_BYTE_CAP {
            break;
        }
        used += line.len() + 1;
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "{STYLE_OPEN}\n{HEADER}\n{}\n{STYLE_CLOSE}",
        lines.join("\n")
    )
}

/// The block for this turn, from the running learn engine and this app's
/// config. Tests read only a pinned config's playbook, never the real config
/// or the process-wide engine.
pub(crate) fn live_style_block() -> String {
    #[cfg(test)]
    let (config, learned) = match crate::perm::pinned_config() {
        Some(config) => (config, Vec::new()),
        None => return String::new(),
    };
    #[cfg(not(test))]
    let (config, learned) = {
        let now_ms = nyx_core::now_ms();
        let learned = nyx_core::learn::hub::read(|e| cues(e.beliefs(), now_ms));
        (crate::perm::config_dir(), learned.unwrap_or_default())
    };
    style_block(&learned, &playbook_rules(&config))
}

#[cfg(test)]
#[path = "behavior_prompt_tests.rs"]
mod tests;
