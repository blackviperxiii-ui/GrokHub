//! Reply references and emoji reaction metadata shared between the agent store
//! and the desktop shell.

use serde::{Deserialize, Serialize};

/// Quick-picker emoji reactions shown on hover/long-press in chat and code views.
pub const QUICK_REACTIONS: &[&str] = &["🔥", "❤️", "👍", "😂", "🤔", "👎", "😡"];

/// What a reaction says about the message it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentiment {
    Positive,
    Fun,
    Unclear,
    Negative,
    Neutral,
}

/// Each quick reaction's sentiment and rating, strongest first within a sign.
/// Any other emoji is `(Neutral, 0)`.
pub const SENTIMENT: &[(&str, Sentiment, i8)] = &[
    ("🔥", Sentiment::Positive, 3),
    ("❤️", Sentiment::Positive, 2),
    ("👍", Sentiment::Positive, 1),
    ("😂", Sentiment::Fun, 1),
    ("🤔", Sentiment::Unclear, 0),
    ("👎", Sentiment::Negative, -2),
    ("😡", Sentiment::Negative, -3),
];

/// A quoted text reply counts half of an emoji.
pub const TEXT_WEIGHT: f64 = 0.5;

/// The `emoji` a quoted text reply's reaction record carries.
pub const REPLY_SIGNAL: &str = "reply";

/// `emoji`'s sentiment and rating; the variation selector is ignored.
pub fn sentiment_of(emoji: &str) -> (Sentiment, i8) {
    let bare = |e: &str| e.trim().trim_end_matches('\u{fe0f}').to_string();
    let emoji = bare(emoji);
    SENTIMENT
        .iter()
        .find(|(e, _, _)| bare(e) == emoji)
        .map_or((Sentiment::Neutral, 0), |&(_, s, r)| (s, r))
}

const PRAISE: &[&str] = &[
    "perfect",
    "nailed it",
    "exactly",
    "great",
    "love it",
    "thanks",
];
const NEGATIONS: &[&str] = &["not", "no", "never", "don't", "isn't", "wasn't", "doesn't"];

/// What a quoted reply's words say about the quoted message: a correction is
/// `(Negative, -2)`, praise with no negation is `(Positive, 1)`, else `None`.
pub fn reply_sentiment(text: &str) -> Option<(Sentiment, i8)> {
    if crate::outcome::is_correction(text) {
        return Some((Sentiment::Negative, -2));
    }
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let has = |phrase: &str| {
        let want: Vec<&str> = phrase.split(' ').collect();
        words.windows(want.len()).any(|w| w == want.as_slice())
    };
    (PRAISE.iter().any(|p| has(p)) && !NEGATIONS.iter().any(|n| has(n)))
        .then_some((Sentiment::Positive, 1))
}

/// An answer's shape as `tone:*` tag ids, read from its text in memory.
///
/// One length: `terse` (under 400 characters), `detailed` (over 1500) or
/// `balanced`. Its structure: `code` (a fenced block), `tables` (a Markdown
/// table), `bullets` (three or more list lines), or `prose` when it has none
/// of those. Its style: `playful` (three or more emoji), `warm` (a kind
/// phrase), `direct` (it opens on the answer, with no filler or warmth), and
/// how it ends: `proactive_next_step` (an offer of what to do next) or
/// `asked_clarifying_q` (a question back). Only the tags leave this function,
/// never a word of the answer.
pub fn tone_features(text: &str) -> Vec<&'static str> {
    let text = text.trim();
    let chars = text.chars().count();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let lower = text.to_lowercase();
    let length = match chars {
        c if c < 400 => "terse",
        c if c > 1500 => "detailed",
        _ => "balanced",
    };
    let code = text.contains("```");
    let tables = lines.iter().any(|l| is_table_rule(l))
        && lines
            .iter()
            .filter(|l| l.trim_start().starts_with('|'))
            .count()
            >= 3;
    let bullets = lines.iter().filter(|l| is_list_line(l)).count() >= 3;
    let emoji = text.chars().filter(|&c| is_emoji(c)).count();
    let warm = WARM_PHRASES.iter().any(|p| lower.contains(p));
    let opener = lines
        .first()
        .map(|l| l.trim().to_lowercase())
        .unwrap_or_default();
    let direct = !warm
        && emoji == 0
        && chars <= 1500
        && !FILLER_OPENERS.iter().any(|f| opener.starts_with(f));
    let closer = lines
        .last()
        .map(|l| l.trim().to_lowercase())
        .unwrap_or_default();
    let offers = OFFER_PHRASES.iter().any(|p| closer.contains(p));
    [
        (length, true),
        ("code", code),
        ("tables", tables),
        ("bullets", bullets),
        ("prose", !code && !tables && !bullets),
        ("playful", emoji >= 3),
        ("warm", warm),
        ("direct", direct),
        ("proactive_next_step", offers),
        ("asked_clarifying_q", !offers && closer.ends_with('?')),
    ]
    .into_iter()
    .filter_map(|(tag, on)| on.then_some(tag))
    .collect()
}

/// Kind phrases that make an answer `warm`.
const WARM_PHRASES: &[&str] = &[
    "glad",
    "happy to help",
    "hope this helps",
    "you've got this",
    "you got this",
    "no worries",
    "don't worry",
    "good luck",
    "nice work",
    "great question",
];

/// Openers that keep an answer from being `direct`.
const FILLER_OPENERS: &[&str] = &[
    "sure",
    "of course",
    "certainly",
    "absolutely",
    "great question",
    "good question",
    "happy to",
    "okay so",
    "well,",
];

/// Closing-line phrases that offer a next step.
const OFFER_PHRASES: &[&str] = &[
    "want me to",
    "shall i",
    "should i ",
    "i can also",
    "if you'd like",
    "if you want, i",
    "next step",
    "let me know if",
];

/// A Markdown table's header rule, like `|---|:--:|`.
fn is_table_rule(line: &str) -> bool {
    let l = line.trim();
    l.starts_with('|') && l.contains("---") && l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn is_list_line(line: &str) -> bool {
    let l = line.trim_start();
    if ["- ", "* ", "+ "].iter().any(|b| l.starts_with(b)) {
        return true;
    }
    let digits = l.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && (l[digits..].starts_with(". ") || l[digits..].starts_with(") "))
}

fn is_emoji(c: char) -> bool {
    matches!(u32::from(c), 0x1F300..=0x1FAFF | 0x2600..=0x27BF)
}

/// Where a reaction signal came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalSource {
    Emoji,
    Reply,
}

impl SignalSource {
    pub fn of(emoji: &str) -> Self {
        if emoji == REPLY_SIGNAL {
            Self::Reply
        } else {
            Self::Emoji
        }
    }

    /// How much one signal from here counts.
    pub fn weight(self) -> f64 {
        match self {
            Self::Emoji => 1.0,
            Self::Reply => TEXT_WEIGHT,
        }
    }
}

/// One reaction signal: ids, the emoji and numbers only, never message text.
#[derive(Debug, Clone, PartialEq)]
pub struct ReactionRow {
    pub session_id: String,
    pub message_id: String,
    /// Empty for a quoted reply.
    pub emoji: String,
    pub sentiment: Sentiment,
    pub rating: i8,
    pub model: Option<String>,
    /// `model@effort`, when the router's learner picked the message's model.
    pub arm: Option<String>,
    /// The ask's task type (`code_small`, `chat`, ...), with `arm`.
    pub kind: Option<String>,
    pub source: SignalSource,
    /// The source's weight, divided by `burst` when the router counted it.
    pub w: f64,
    /// [`ReactionEntry::burst`].
    pub burst: Option<u32>,
    pub ts_ms: u64,
}

impl ReactionRow {
    /// The row for one active reaction. A record without a stored rating
    /// (0.122) takes the table's.
    pub fn from_entry(session_id: &str, entry: &ReactionEntry) -> Self {
        let source = SignalSource::of(&entry.emoji);
        let (sentiment, rating) = match (source, entry.rating) {
            (SignalSource::Emoji, stored) => {
                let (s, r) = sentiment_of(&entry.emoji);
                (s, stored.unwrap_or(r))
            }
            (SignalSource::Reply, stored) => {
                let r = stored.unwrap_or(0);
                let s = match r.signum() {
                    1 => Sentiment::Positive,
                    -1 => Sentiment::Negative,
                    _ => Sentiment::Neutral,
                };
                (s, r)
            }
        };
        Self {
            session_id: session_id.to_string(),
            message_id: entry.message_id.clone(),
            emoji: match source {
                SignalSource::Emoji => entry.emoji.clone(),
                SignalSource::Reply => String::new(),
            },
            sentiment,
            rating,
            model: entry.model.clone(),
            arm: entry.arm.clone(),
            kind: entry.kind.clone(),
            source,
            w: source.weight() / f64::from(entry.burst.unwrap_or(1).max(1)),
            burst: entry.burst,
            ts_ms: entry.ts_ms,
        }
    }

    /// The rating as it counts: `rating * w`.
    pub fn weighted(&self) -> f64 {
        f64::from(self.rating) * self.w
    }
}

const REPLY_PREFIX: &str = "<!--reply:";
const REPLY_SUFFIX: &str = "-->";

/// Reference to the message being replied to (quoted inline and passed to the agent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyRef {
    pub id: String,
    pub role: String,
    pub text: String,
}

/// Persisted emoji reaction on a chat or code message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionEntry {
    pub message_id: String,
    pub emoji: String,
    pub ts_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// The emoji's rating when it was added ([`SENTIMENT`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<i8>,
    /// The ask's task type of the reacted message, when the learner saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The learner's `model@effort` arm for the reacted message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arm: Option<String>,
    /// The router counted this signal as its chat's `burst`-th within ten
    /// minutes, at `1/burst` weight. `None`: it never counted (saved before
    /// 0.123, or while learning was paused).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<u32>,
}

/// Format a quoted reply context prefix so the agent prompt explicitly sees
/// the replied-to message id and text, while UI replay strips the prefix via
/// [`parse_reply_context`].
pub fn format_reply_context(reply: &ReplyRef) -> String {
    let meta = serde_json::to_string(reply).unwrap_or_else(|_| "{}".to_string());
    let safe_meta = meta.replace("-->", "--\\u003e");
    let snippet: String = reply
        .text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(280)
        .collect();
    format!(
        "{REPLY_PREFIX}{safe_meta}{REPLY_SUFFIX}\n[Replying to message {}: \"{snippet}\"]\n",
        reply.id
    )
}

/// Extract a leading reply context block created by [`format_reply_context`],
/// returning `(Some(ReplyRef), remaining_user_text)` or `(None, raw)`.
pub fn parse_reply_context(raw: &str) -> (Option<ReplyRef>, &str) {
    let Some(rest) = raw.strip_prefix(REPLY_PREFIX) else {
        return (None, raw);
    };
    let Some(end_meta) = rest.find(REPLY_SUFFIX) else {
        return (None, raw);
    };
    let meta_json = &rest[..end_meta];
    let Ok(reply) = serde_json::from_str::<ReplyRef>(meta_json) else {
        return (None, raw);
    };
    let after_meta = &rest[end_meta + REPLY_SUFFIX.len()..];
    let after_newline = after_meta
        .strip_prefix("\r\n")
        .or_else(|| after_meta.strip_prefix('\n'))
        .unwrap_or(after_meta);
    let expected_bracket = format!("[Replying to message {}:", reply.id);
    if let Some(after_line) = after_newline.strip_prefix(&expected_bracket) {
        if let Some((line_end, tail)) = after_line.split_once('\n') {
            if line_end.trim_end_matches('\r').ends_with(']') {
                return (Some(reply), tail);
            }
        }
    }
    (Some(reply), after_newline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_context_round_trips_with_id_and_text_for_agent() {
        let r = ReplyRef {
            id: "m-1".into(),
            role: "assistant".into(),
            text: "Use a worktree off beta".into(),
        };
        let prompt = format!("{}{}", format_reply_context(&r), "sounds good, do that");
        assert!(prompt.contains("m-1"), "{prompt}");
        assert!(prompt.contains("Use a worktree off beta"), "{prompt}");
        let (parsed, clean) = parse_reply_context(&prompt);
        assert_eq!(parsed, Some(r));
        assert_eq!(clean, "sounds good, do that");
    }

    #[test]
    fn parse_reply_context_strips_crlf_headers() {
        let raw = "<!--reply:{\"id\":\"m-2\",\"role\":\"assistant\",\"text\":\"hi\"}-->\r\n[Replying to message m-2: \"hi\"]\r\nfollow up";
        let (parsed, tail) = parse_reply_context(raw);
        assert_eq!(
            parsed,
            Some(ReplyRef {
                id: "m-2".into(),
                role: "assistant".into(),
                text: "hi".into(),
            })
        );
        assert_eq!(tail, "follow up");
    }

    #[test]
    fn quick_reactions_match_spec_order() {
        assert_eq!(QUICK_REACTIONS, ["🔥", "❤️", "👍", "😂", "🤔", "👎", "😡"]);
    }

    fn entry(emoji: &str, rating: Option<i8>) -> ReactionEntry {
        ReactionEntry {
            message_id: "m-1".into(),
            emoji: emoji.into(),
            ts_ms: 7,
            model: None,
            route: None,
            rating,
            kind: None,
            arm: None,
            burst: None,
        }
    }

    #[test]
    fn sentiment_table_literals() {
        let got: Vec<(&str, Sentiment, i8)> = QUICK_REACTIONS
            .iter()
            .map(|e| {
                let (s, r) = sentiment_of(e);
                (*e, s, r)
            })
            .collect();
        use Sentiment::*;
        assert_eq!(
            got,
            [
                ("🔥", Positive, 3),
                ("❤️", Positive, 2),
                ("👍", Positive, 1),
                ("😂", Fun, 1),
                ("🤔", Unclear, 0),
                ("👎", Negative, -2),
                ("😡", Negative, -3),
            ]
        );
        assert_eq!(sentiment_of("❤"), (Positive, 2));
    }

    #[test]
    fn unknown_emoji_is_neutral_and_moves_nothing() {
        assert_eq!(sentiment_of("🦄"), (Sentiment::Neutral, 0));
        let row = ReactionRow::from_entry("shell-1", &entry("🦄", None));
        assert_eq!(row.rating, 0);
        assert_eq!(row.weighted(), 0.0);
    }

    #[test]
    fn reply_sentiment_reads_praise_and_corrections() {
        assert_eq!(reply_sentiment("perfect"), Some((Sentiment::Positive, 1)));
        assert_eq!(
            reply_sentiment("Nailed it, thanks!"),
            Some((Sentiment::Positive, 1))
        );
        assert_eq!(
            reply_sentiment("no, wrong"),
            Some((Sentiment::Negative, -2))
        );
        assert_eq!(
            reply_sentiment("no, that's wrong"),
            Some((Sentiment::Negative, -2))
        );
        assert_eq!(reply_sentiment("ok cool"), None);
        assert_eq!(
            reply_sentiment("that's not great"),
            Some((Sentiment::Negative, -2))
        );
        assert_eq!(reply_sentiment("great, but not quite"), None);
    }

    #[test]
    fn quoted_reply_rows_count_half_of_an_emoji() {
        let praise = ReactionRow::from_entry("shell-1", &entry(REPLY_SIGNAL, Some(1)));
        assert_eq!(
            (praise.source, praise.sentiment, praise.emoji.as_str()),
            (SignalSource::Reply, Sentiment::Positive, "")
        );
        assert_eq!(praise.weighted(), 0.5);
        let wrong = ReactionRow::from_entry("shell-1", &entry(REPLY_SIGNAL, Some(-2)));
        assert_eq!(wrong.sentiment, Sentiment::Negative);
        assert_eq!(wrong.weighted(), -1.0);
        let fire = ReactionRow::from_entry("shell-1", &entry("🔥", None));
        assert_eq!(
            (fire.source, fire.rating, fire.weighted()),
            (SignalSource::Emoji, 3, 3.0)
        );
    }

    #[test]
    fn tone_features_tag_an_answers_shape() {
        assert_eq!(
            tone_features("Run `cargo test`."),
            ["terse", "prose", "direct"]
        );
        assert_eq!(
            tone_features("Sure, use this:\n```rust\nfn main() {}\n```"),
            ["terse", "code"]
        );
        let long_list = format!("{}\n- one\n* two\n3. three", "x".repeat(1600));
        assert_eq!(tone_features(&long_list), ["detailed", "bullets"]);
        let table = "| a | b |\n|---|:-:|\n| 1 | 2 |\nHope this helps!";
        assert_eq!(tone_features(table), ["terse", "tables", "warm"]);
        let medium = format!("{} 🔥🎉❤️\nWant me to set it up?", "a".repeat(500));
        assert_eq!(
            tone_features(&medium),
            ["balanced", "prose", "playful", "proactive_next_step"]
        );
        // Two list lines and two emoji are below the bar; a closing
        // question that offers nothing asks back.
        let plain = format!(
            "- a\n- b\n{} 🔥🎉\nWhich version are you on?",
            "a".repeat(500)
        );
        assert_eq!(
            tone_features(&plain),
            ["balanced", "prose", "asked_clarifying_q"]
        );
    }
}
