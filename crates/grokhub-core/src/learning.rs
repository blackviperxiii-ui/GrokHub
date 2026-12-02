//! Durable insights. Pin into context. Secrets never here.

use serde::{Deserialize, Serialize};

use crate::is_plain_text;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LearningInsight {
    pub key: String,
    pub text: String,
    pub hits: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearningState {
    #[serde(default)]
    pub insights: Vec<LearningInsight>,
    #[serde(default)]
    pub total_turns: u32,
    #[serde(default)]
    pub last_reflection_at: u64,
    /// `total_turns` the last time a model review was spent. Quiet days stay free.
    #[serde(default)]
    pub reviewed_turns: u32,
    /// What each part has seen for itself. The engine is the only reader that
    /// turns these into directives for other parts.
    #[serde(default)]
    pub part_notes: Vec<crate::cabin_engine::PartNote>,
    #[serde(default)]
    pub directives: Vec<crate::cabin_engine::CabinDirective>,
}

/// A paid nightly review is worth it after several new turns.
pub fn review_worth_tokens(total_turns: u32, reviewed_turns: u32) -> bool {
    total_turns.saturating_sub(reviewed_turns) >= 8
}

pub fn upsert_insight(state: &mut LearningState, key: &str, text: &str) {
    if !is_plain_text(text) {
        return;
    }
    let key: String = key.chars().take(80).collect();
    let text: String = text.chars().take(280).collect();
    if key.is_empty() || text.len() < 8 {
        return;
    }
    if let Some(i) = state.insights.iter_mut().find(|i| i.key == key) {
        i.text = text;
        i.hits = i.hits.saturating_add(1);
        return;
    }
    state.insights.push(LearningInsight { key, text, hits: 1 });
    if state.insights.len() > 40 {
        state.insights.remove(0);
    }
}

pub fn insight_pin(state: &LearningState) -> String {
    state
        .insights
        .iter()
        .take(12)
        .map(|i| format!("- {}", i.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Short brief for every surface that should know this person. Habits and
/// skips first. Capped so a turn does not grow with the whole memory.
pub fn serve_brief(state: &LearningState) -> String {
    let mut rows: Vec<&LearningInsight> = state
        .insights
        .iter()
        .filter(|i| lesson_line_ok(&i.text))
        .collect();
    rows.sort_by_key(|i| {
        let pri = if i.key.starts_with("habit:") || i.key.starts_with("skip:") {
            0
        } else if i.key.starts_with("pref:") {
            1
        } else {
            2
        };
        (pri, std::cmp::Reverse(i.hits))
    });
    let mut out = String::new();
    for row in rows.into_iter().take(4) {
        let line = row.text.trim();
        if out.len() + line.len() + 1 > 360 {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

fn lesson_line_ok(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 8 || !crate::is_plain_text(t) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    !lower.contains("sk-")
        && !lower.contains("password")
        && !lower.contains("api key")
        && !lower.contains("token ")
}

pub fn record_turn(state: &mut LearningState) {
    state.total_turns = state.total_turns.saturating_add(1);
}

pub fn insight_key_for_fact(fact: &str) -> String {
    let lower = fact.to_ascii_lowercase();
    let slug: String = lower
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug: String = slug
        .split('-')
        .filter(|w| w.len() >= 2)
        .take(4)
        .collect::<Vec<_>>()
        .join("-");
    let kind = if looks_like_user_pref(&lower) {
        "pref"
    } else if is_actionable_need(&lower) {
        "need"
    } else {
        "fact"
    };
    format!("{kind}:{slug}")
}

/// Anticipate and `need:` keys require a real reminder, not polite "if you need".
pub fn is_actionable_need(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("need to ") || t.contains("remind me") || t.contains("remember to")
}

pub fn looks_like_user_pref(fact: &str) -> bool {
    let l = fact.to_ascii_lowercase();
    l.contains("prefer")
        || l.contains("my name")
        || l.contains("i use")
        || l.contains("editor")
        || l.contains("project")
}

/// Why [`classify_non_durable`] rejected a candidate memory line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonDurableReason {
    Empty,
    Redirect,
    Chitchat,
    Question,
    ImperativeCommand,
}

fn collapse_elongations(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut run = 0usize;
    for ch in text.chars() {
        if Some(ch) == prev {
            run += 1;
            // Collapse 3+ identical characters to 2 ("sooo" -> "soo") while
            // preserving normal doubles ("good", "cool", "look").
            if run <= 2 {
                out.push(ch);
            }
        } else {
            prev = Some(ch);
            run = 1;
            out.push(ch);
        }
    }
    out
}

fn collapse_stretched_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut prev: Option<char> = None;
    for ch in word.chars() {
        if Some(ch) != prev {
            out.push(ch);
            prev = Some(ch);
        }
    }
    out
}

fn is_laugh_token(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if w.is_empty() {
        return false;
    }
    let collapsed = collapse_stretched_word(w);
    if matches!(
        collapsed.as_str(),
        "lol" | "lmao" | "lmfao" | "rofl" | "roflmao" | "hehe" | "haha" | "hihi" | "jaja"
    ) {
        return true;
    }
    if w.len() >= 4 {
        let bytes = w.as_bytes();
        let mut i = 0;
        let mut pairs = 0usize;
        while i + 1 < bytes.len() {
            if matches!(bytes[i], b'h' | b'j') && matches!(bytes[i + 1], b'a' | b'e' | b'i' | b'o')
            {
                pairs += 1;
                i += 2;
            } else {
                break;
            }
        }
        if pairs >= 2 && (i == bytes.len() || (i + 1 == bytes.len() && bytes[i] == b'h')) {
            return true;
        }
    }
    false
}

fn strip_trailing_punct(s: &str) -> &str {
    s.trim()
        .trim_end_matches(['!', '?', '.', ',', '~', ';', ':'])
        .trim()
}

fn normalize_space_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn normalized_words(stripped: &str) -> Vec<&str> {
    stripped
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

/// True for casual greetings, banter, flirting, laughter, and filler reactions.
pub fn is_greeting_chitchat(fact: &str) -> bool {
    let norm = normalize_space_lower(fact);
    let stripped = strip_trailing_punct(&norm);
    if stripped.is_empty() {
        return true;
    }

    let words = normalized_words(stripped);
    if words.is_empty() {
        return true;
    }
    if words.iter().all(|w| is_laugh_token(w)) {
        return true;
    }

    // Normalize stretched greeting/filler words ("sooo" -> "so", "hiii" -> "hi", "heyyy" -> "hey").
    let norm_words: Vec<String> = words
        .iter()
        .map(|w| {
            let collapsed = collapse_stretched_word(w);
            match collapsed.as_str() {
                "hi" | "hey" | "helo" | "yo" | "sup" | "hiya" | "howdy" | "so" | "ok" | "okay"
                | "kk" | "bro" | "bruh" | "lol" | "ty" | "thx" | "gn" | "gm" => {
                    if collapsed == "helo" {
                        "hello".to_string()
                    } else {
                        collapsed
                    }
                }
                _ => collapse_elongations(w),
            }
        })
        .collect();
    let joined = norm_words.join(" ");

    const EXACT_CHITCHAT: &[&str] = &[
        "hi",
        "hey",
        "hello",
        "yo",
        "sup",
        "hiya",
        "howdy",
        "hi there",
        "hey there",
        "hello there",
        "how are you",
        "how are you doing",
        "how you doing",
        "how you doin",
        "how u doing",
        "how u doin",
        "how r u",
        "how's it going",
        "hows it going",
        "how is it going",
        "how's your day",
        "hows your day",
        "how was your day",
        "how you been",
        "how have you been",
        "what's up",
        "whats up",
        "what up",
        "wyd",
        "wya",
        "hbu",
        "nm u",
        "good morning",
        "good afternoon",
        "good evening",
        "good night",
        "hi how are you",
        "hey how are you",
        "hello how are you",
        "so how are you",
        "say hi",
        "say hello",
        "its all good",
        "it's all good",
        "all good",
        "no worries",
        "no problem",
        "fair enough",
        "sounds good",
        "got it",
        "makes sense",
        "i see",
        "good to know",
        "for sure",
        "of course",
        "same just living the dream",
        "just living the dream",
        "living the dream",
        "just chilling",
        "just chillin",
        "chilling",
        "chillin",
        "nothing much",
        "not much",
        "same here",
        "me too",
        "same",
        "mood",
        "facts",
        "true",
        "bet",
        "word",
        "fr",
        "ok",
        "okay",
        "k",
        "kk",
        "yep",
        "yup",
        "nope",
        "nah",
        "yea",
        "yeah",
        "yes",
        "no",
        "sure",
        "nice",
        "cool",
        "awesome",
        "great",
        "sweet",
        "neat",
        "wow",
        "omg",
        "wtf",
        "bruh",
        "bro",
        "dude",
        "man",
        "rip",
        "gg",
        "ty",
        "thx",
        "thanks",
        "thank you",
        "thanks so much",
        "thank you so much",
        "np",
        "yw",
        "nvm",
        "idk",
        "idc",
        "brb",
        "gtg",
        "ttyl",
        "gn",
        "gm",
        "bye",
        "cya",
        "see ya",
        "see you",
        "see you later",
        "talk to you later",
        "take care",
        "you too",
        "look there",
        "look here",
        "look at that",
        "look at this",
        "check this out",
        "watch this",
        "wait what",
        "hold on",
        "one sec",
        "just a sec",
        "my bad",
        "sorry",
        "oops",
        "whoops",
        "hmm",
        "hm",
        "huh",
        "uh",
        "um",
        "ah",
        "oh",
        "test",
        "testing",
        "ping",
        "pong",
        "hello world",
        "long time no see",
    ];
    if EXACT_CHITCHAT.contains(&stripped) || EXACT_CHITCHAT.contains(&joined.as_str()) {
        return true;
    }
    if stripped.starts_with("say hi ")
        || stripped.starts_with("say hello ")
        || joined.starts_with("say hi ")
        || joined.starts_with("say hello ")
    {
        return true;
    }

    // Greeting + vocatives / banter / check-in ("sup girl", "hey baby girl", "sooo how are you").
    const GREET_HEADS: &[&str] = &[
        "hi",
        "hey",
        "hello",
        "yo",
        "sup",
        "hiya",
        "howdy",
        "so",
        "morning",
        "afternoon",
        "evening",
    ];
    const VOCATIVES: &[&str] = &[
        "girl", "boy", "man", "bro", "bruh", "dude", "fam", "babe", "baby", "cutie", "sweetie",
        "honey", "dear", "friend", "buddy", "mate", "boss", "chief", "yall", "y'all", "there",
        "everyone", "guys", "homie", "bestie", "queen", "king", "gorgeous", "handsome",
    ];
    if let Some((first, rest)) = norm_words.split_first() {
        if GREET_HEADS.contains(&first.as_str()) {
            if rest.is_empty() {
                return true;
            }
            if rest.iter().all(|w| VOCATIVES.contains(&w.as_str())) {
                return true;
            }
            let rest_joined = rest.join(" ");
            if EXACT_CHITCHAT.contains(&rest_joined.as_str()) {
                return true;
            }
            // Also e.g. "hey baby girl how are you"
            let without_leading_vocatives: Vec<&str> = rest
                .iter()
                .map(String::as_str)
                .skip_while(|w| VOCATIVES.contains(w))
                .collect();
            if without_leading_vocatives.is_empty()
                || EXACT_CHITCHAT.contains(&without_leading_vocatives.join(" ").as_str())
            {
                return true;
            }
        }
    }

    // Trailing laugh or filler reaction on a short casual phrase ("same lol", "all good haha").
    norm_words.len() <= 4
        && norm_words
            .iter()
            .any(|w| is_laugh_token(w) || matches!(w.as_str(), "lol" | "lmao" | "bruh"))
        && !looks_like_user_pref(&joined)
}

/// True for ephemeral questions, whether or not they end with `?`.
pub fn is_ephemeral_question(fact: &str) -> bool {
    let trimmed = fact.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('?') {
        return true;
    }
    let norm = normalize_space_lower(trimmed);
    let stripped = strip_trailing_punct(&norm);
    const QUESTION_STARTS: &[&str] = &[
        "who is ",
        "who are ",
        "who was ",
        "who were ",
        "who's ",
        "whos ",
        "who do ",
        "who did ",
        "who can ",
        "what is ",
        "what are ",
        "what was ",
        "what were ",
        "what's ",
        "whats ",
        "what do ",
        "what does ",
        "what did ",
        "what time ",
        "what kind ",
        "what should ",
        "what can ",
        "where is ",
        "where are ",
        "where was ",
        "where were ",
        "where's ",
        "wheres ",
        "where do ",
        "where does ",
        "where did ",
        "where can ",
        "when is ",
        "when are ",
        "when was ",
        "when were ",
        "when do ",
        "when does ",
        "when did ",
        "when will ",
        "when can ",
        "why is ",
        "why are ",
        "why was ",
        "why were ",
        "why do ",
        "why does ",
        "why did ",
        "why won't ",
        "why wont ",
        "why can't ",
        "why cant ",
        "why would ",
        "how is ",
        "how are ",
        "how was ",
        "how were ",
        "how do ",
        "how does ",
        "how did ",
        "how can ",
        "how could ",
        "how would ",
        "how should ",
        "how to ",
        "how much ",
        "how many ",
        "how long ",
        "how old ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "do you ",
        "did you ",
        "are you ",
        "have you ",
        "is there ",
        "are there ",
        "is it ",
        "is this ",
        "is that ",
        "does it ",
        "does this ",
        "does that ",
        "should i ",
        "should we ",
        "can i ",
        "could i ",
        "am i ",
        "were you ",
    ];
    QUESTION_STARTS
        .iter()
        .any(|prefix| stripped.starts_with(prefix))
}

/// True for one-off imperative task prompts, tool invocations, QA checks, and agent steering.
pub fn is_imperative_command(fact: &str) -> bool {
    let norm = normalize_space_lower(fact);
    let stripped = strip_trailing_punct(&norm);
    if stripped.is_empty() {
        return false;
    }

    const COMMAND_MARKERS: &[&str] = &[
        "qa check:",
        "qa check ",
        "smoke check:",
        "sanity check:",
        "reply with just",
        "reply only with",
        "respond with just",
        "respond with only",
        "answer with just",
        "answer only with",
        "run the shell command",
        "run shell command",
        "execute the command",
        "execute command",
        "don't just plan",
        "dont just plan",
        "do not just plan",
        "summarize when done",
        "actually investigate",
        "drive the desktop now",
        "look_at_screen",
        "run_command",
        "computer-use",
        "computer use tool",
        "shell tool",
        "read the card",
        "work that card",
        "working that card",
        "continue working",
        "you stopped again",
        "keep going",
        "(previous ask:",
    ];
    if COMMAND_MARKERS.iter().any(|m| stripped.contains(m)) {
        return true;
    }

    // Tool-directed phrasings like "use your X tool" or "call the X tool".
    if (stripped.contains("use your ")
        || stripped.contains("use the ")
        || stripped.contains("call your ")
        || stripped.contains("call the "))
        && (stripped.contains(" tool")
            || stripped.contains(" shell")
            || stripped.contains(" terminal")
            || stripped.contains(" screen")
            || stripped.contains(" browser"))
    {
        return true;
    }

    // Actionable user reminders ("need to flash...", "remind me...") stay allowed unless
    // phrased as a directive to the assistant ("you need to ...").
    if is_actionable_need(stripped) && !stripped.starts_with("you need to ") {
        return false;
    }

    let mut body = stripped;
    loop {
        let next = [
            "please ",
            "pls ",
            "plz ",
            "just ",
            "now ",
            "actually ",
            "go ahead and ",
            "go ahead, ",
            "ok ",
            "okay ",
            "hey ",
            "yo ",
            "can you ",
            "could you ",
            "would you ",
        ]
        .iter()
        .find_map(|prefix| body.strip_prefix(prefix))
        .map(str::trim_start);
        match next {
            Some(rest) if !rest.is_empty() => body = rest,
            _ => break,
        }
    }

    const IMPERATIVE_PREFIXES: &[&str] = &[
        "run ",
        "execute ",
        "exec ",
        "generate ",
        "gen ",
        "create ",
        "make ",
        "draw ",
        "render ",
        "paint ",
        "sketch ",
        "fetch ",
        "download ",
        "upload ",
        "open ",
        "close ",
        "click ",
        "type ",
        "press ",
        "scroll ",
        "read ",
        "list ",
        "show ",
        "find ",
        "search ",
        "grep ",
        "check ",
        "verify ",
        "test ",
        "inspect ",
        "debug ",
        "audit ",
        "review ",
        "fix ",
        "edit ",
        "modify ",
        "refactor ",
        "update ",
        "patch ",
        "delete ",
        "remove ",
        "kill ",
        "restart ",
        "start ",
        "stop ",
        "build ",
        "compile ",
        "deploy ",
        "install ",
        "uninstall ",
        "summarize ",
        "explain ",
        "describe ",
        "translate ",
        "convert ",
        "analyze ",
        "tell me ",
        "give me ",
        "send me ",
        "show me ",
        "write a ",
        "write an ",
        "write the ",
        "write me ",
        "write this ",
        "draft a ",
        "draft the ",
        "continue ",
        "proceed ",
        "try again",
        "do it ",
        "do that ",
        "do this ",
        "reply ",
        "respond ",
        "answer ",
        "say ",
        "use your ",
        "call your ",
        "invoke ",
    ];
    const IMPERATIVE_EXACT: &[&str] = &[
        "continue",
        "proceed",
        "keep going",
        "try again",
        "do it",
        "do that",
        "do this",
        "run it",
        "fix it",
        "check it",
        "stop",
        "go",
    ];
    IMPERATIVE_EXACT.contains(&body) || IMPERATIVE_PREFIXES.iter().any(|p| body.starts_with(p))
}

/// Classify why a line is not durable memory, or `None` when it passes all gates.
pub fn classify_non_durable(fact: &str) -> Option<NonDurableReason> {
    let c = fact.trim();
    if c.is_empty() {
        return Some(NonDurableReason::Empty);
    }
    if c.starts_with("New direction:") || c.to_ascii_lowercase().contains("(previous ask:") {
        return Some(NonDurableReason::Redirect);
    }
    if is_greeting_chitchat(c) {
        return Some(NonDurableReason::Chitchat);
    }
    if is_ephemeral_question(c) {
        return Some(NonDurableReason::Question);
    }
    if is_imperative_command(c) {
        return Some(NonDurableReason::ImperativeCommand);
    }
    // Standalone 1-word raw chat lines are not durable personal facts unless they look like a user preference.
    let norm = normalize_space_lower(c);
    let stripped = strip_trailing_punct(&norm);
    if normalized_words(stripped).len() == 1 && !looks_like_user_pref(c) {
        return Some(NonDurableReason::Chitchat);
    }
    None
}

/// Greeting chit-chat, banter, one-off commands, questions, and in-flight redirects are not durable memory.
pub fn is_durable_fact(fact: &str) -> bool {
    classify_non_durable(fact).is_none()
}

pub fn prune_ephemeral_insights(state: &mut LearningState) -> bool {
    let n = state.insights.len();
    state.insights.retain(|i| is_durable_fact(&i.text));
    state.insights.len() != n
}

pub fn user_pref_facts(facts: &[String]) -> Vec<String> {
    facts
        .iter()
        .filter(|f| looks_like_user_pref(f))
        .cloned()
        .collect()
}

pub fn extract_insights(state: &mut LearningState, facts: &[String]) {
    for fact in facts {
        if !is_durable_fact(fact) {
            continue;
        }
        upsert_insight(state, &insight_key_for_fact(fact), fact);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_and_redact() {
        let mut s = LearningState::default();
        upsert_insight(&mut s, "pref:editor", "prefer nvim");
        upsert_insight(&mut s, "pref:editor", "prefer helix");
        assert_eq!(s.insights.len(), 1);
        assert!(s.insights[0].text.contains("helix"));
        upsert_insight(&mut s, "secret", "token sk-abcdefghijklmnopqrstuv");
        assert_eq!(s.insights.len(), 1);
        assert!(insight_pin(&s).contains("helix"));
        let mut learned = LearningState::default();
        extract_insights(
            &mut learned,
            &[
                "prefer nvim".into(),
                "need to flash the pi tonight".into(),
                "token sk-abcdefghijklmnopqrstuv".into(),
            ],
        );
        assert!(learned.insights.iter().any(|i| i.key.starts_with("pref:")));
        assert!(learned.insights.iter().any(|i| i.key.starts_with("need:")));
        assert!(!insight_pin(&learned).contains("sk-"));
        assert_eq!(
            user_pref_facts(&["prefer nvim".into(), "need wifi".into()]),
            vec!["prefer nvim".to_string()]
        );
    }

    #[test]
    fn greeting_chitchat_is_not_a_fact() {
        assert!(!is_durable_fact("hi how are you"));
        assert!(!is_durable_fact("say hi in one sentence"));
        assert!(!is_durable_fact(
            "New direction: firefox --remote-debugging-port=9222\n\n(Previous ask: )"
        ));
        assert!(is_durable_fact("prefer nvim"));
        let mut s = LearningState::default();
        extract_insights(
            &mut s,
            &[
                "hi how are you".into(),
                "prefer helix".into(),
                "say hi in one sentence".into(),
            ],
        );
        assert_eq!(s.insights.len(), 1);
        assert!(s.insights[0].text.contains("helix"));
        assert!(
            !insight_key_for_fact("let me know if you need anything").starts_with("need:"),
            "polite 'if you need' is not an anticipate trigger"
        );
        assert!(
            !insight_key_for_fact("I need coffee").starts_with("need:"),
            "bare 'I need X' is not a scheduled reminder"
        );
        assert!(insight_key_for_fact("need to flash the pi tonight").starts_with("need:"));
        assert!(insight_key_for_fact("remind me to check the board").starts_with("need:"));
        upsert_insight(&mut s, "fact:hi-how-are-you", "hi how are you");
        assert!(prune_ephemeral_insights(&mut s));
        assert_eq!(s.insights.len(), 1);
        assert!(s.insights[0].text.contains("helix"));
        assert!(!prune_ephemeral_insights(&mut s));
    }

    #[test]
    fn serve_brief_is_short_and_a_skip_blocks_that_idea() {
        let mut s = LearningState::default();
        upsert_insight(
            &mut s,
            "habit:21:id:think",
            "Around 21:00 they use Think Harder.",
        );
        upsert_insight(&mut s, "skip:21:night", "Around 21:00 they skip night.");
        upsert_insight(&mut s, "secret", "token sk-abcdefghijklmnopqrstuvwx");
        let brief = serve_brief(&s);
        assert!(brief.contains("Think Harder"));
        assert!(brief.contains("skip night"));
        assert!(!brief.contains("sk-"));
        assert!(brief.len() <= 360);
        assert!(crate::update_feed::setup_blocked_by_lessons(
            "Nightly wrap-up",
            &brief
        ));
        assert!(!crate::update_feed::setup_blocked_by_lessons(
            "Morning reminder",
            &brief
        ));
        assert_eq!(
            crate::update_feed::lesson_rank_delta("Nightly wrap-up", &brief),
            -800
        );
    }

    #[test]
    fn rejects_casual_banter_flirting_commands_and_questions() {
        let rejected = [
            "lol",
            "haha",
            "hahaha",
            "sup girl",
            "hey baby girl",
            "sooo how are you",
            "its all good",
            "same just living the dream",
            "look there",
            "ok",
            "bruh",
            "Run the shell command ls -la",
            "QA check: reply with just the word ok.",
            "generate 5 pics of a mountain",
            "generate the images",
            "Don't just plan — actually investigate my machine now with your tools. Summarize when done.",
            "Use your look_at_screen tool to inspect the window",
            "read the card and summarize it",
            "continue working that card",
            "you stopped again keep going",
            "how do I clear the cache in my browser",
            "what editor do I prefer?",
            "generate 5 pics for my project",
            "read the project card",
        ];
        for sample in rejected {
            assert!(
                !is_durable_fact(sample),
                "expected non-durable rejection for: {sample:?}"
            );
        }

        let kept = [
            "prefer nvim",
            "I use Windows 11 with PowerShell",
            "Prefers concise diffs without preamble",
            "Plays World of Warcraft on weekends",
            "I need to flash the pi tonight",
            "Works night shifts at the warehouse",
            "When working in Rust, prefers cargo check before full builds",
        ];
        for sample in kept {
            assert!(
                is_durable_fact(sample),
                "expected durable fact acceptance for: {sample:?}"
            );
        }
    }

    #[test]
    fn single_word_non_greeting_is_not_chitchat_but_is_non_durable() {
        assert!(!is_greeting_chitchat("Sam"));
        assert!(is_greeting_chitchat("lol"));
        assert!(!is_durable_fact("Sam"));
        assert_eq!(
            classify_non_durable("Sam"),
            Some(NonDurableReason::Chitchat)
        );
    }
}
