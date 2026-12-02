//! What a chat teaches the cabin, as clean lines for USER.md, SOUL.md and
//! MEMORY.md. A user message becomes a note only when it states a lasting
//! fact about the user, corrects how the agent behaves, or asks the cabin to
//! remember something. Everything else (questions, chatter, task requests)
//! is never written, so raw chat can't pile up in the files.
//!
//! Each note has a key. A newer note with the same key replaces the old line
//! ("call me Sam" after "my name is Alex"), so the files describe who the
//! user and the agent are now instead of collecting duplicates.

use crate::adult_guard::{self, Risk};
use crate::learning::is_greeting_chitchat;
use crate::reflect::MemoryEdit;
use crate::{is_plain_text, redact_recall};

/// Messages longer than this are tasks or pastes, not facts.
const NOTE_MAX_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteFile {
    /// Who the user is: name, work, setup, games, how they like replies.
    User,
    /// Who the agent is: corrections and habits the user asked for.
    Soul,
    /// Anything the user asked the cabin to remember.
    Memory,
}

impl NoteFile {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::User => "USER.md",
            Self::Soul => "SOUL.md",
            Self::Memory => "MEMORY.md",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::User => "# User",
            Self::Soul => "# Soul",
            Self::Memory => "# Memory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub file: NoteFile,
    /// Same key, same slot: a newer note replaces the line.
    pub key: String,
    /// The line without its `- ` bullet (and, for MEMORY.md, without its date).
    pub text: String,
}

/// Whether `text` may be written to a memory file: one short plain line
/// with nothing for recall redaction to hide (emails, secrets, numbers) and
/// no adult content. User messages and the model's `USER_FACT:` lines both
/// pass through this.
pub fn is_safe_note_text(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty()
        && text.chars().count() <= NOTE_MAX_CHARS
        && !text.contains('\n')
        && is_plain_text(text)
        && redact_recall(text).0 == text
        && adult_guard::check(text) == Risk::Clean
}

/// The note one user message teaches, if any.
pub fn note_from_message(message: &str) -> Option<Note> {
    let msg = message.trim();
    if !is_safe_note_text(msg)
        || msg.starts_with('/')
        || msg.ends_with('?')
        || is_noisy_chat_chatter(msg)
        || is_imperative_task_prompt(msg)
    {
        return None;
    }
    let body = strip_lead(msg);
    let lower = body.to_ascii_lowercase();
    if let Some(rest) = strip_any(&lower, body, &["remember that ", "remember ", "note that "]) {
        let text = sentence(rest);
        if text.is_empty() || is_noisy_chat_chatter(&text) || is_imperative_task_prompt(&text) {
            return None;
        }
        return Some(Note {
            file: NoteFile::Memory,
            key: format!("memory:{}", slug(&text, 6)),
            text,
        });
    }
    if let Some(note) = soul_note(&lower, body) {
        return Some(note);
    }
    user_note(&lower, body)
}

/// Corrections and standing asks about the agent's behavior: strictly
/// assistant identity, tone, voice, and communication style.
fn soul_note(lower: &str, body: &str) -> Option<Note> {
    if is_disallowed_soul_line(body) || is_noisy_chat_chatter(body) {
        return None;
    }
    const NEVER: [&str; 6] = ["don't ", "dont ", "do not ", "never ", "stop ", "quit "];
    const ALWAYS: [&str; 3] = ["always ", "from now on, ", "from now on "];
    let (lead, rest) = if let Some(rest) = strip_any(lower, body, &NEVER) {
        ("Don't", rest)
    } else {
        ("Always", strip_any(lower, body, &ALWAYS)?)
    };
    let rest = sentence(rest);
    let rest = rest.trim_end_matches('.');
    // Multi-sentence chat turns ("Don't just plan — ... Summarize when done.")
    // are task instructions, not lasting persona/style rules.
    if has_multiple_sentences(rest) {
        return None;
    }
    let first = rest
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    // "don't worry about it" and "never mind" are chat, not a habit.
    const CHAT: [&str; 9] = [
        "worry",
        "mind",
        "bother",
        "care",
        "know",
        "think",
        "get",
        "understand",
        "see",
    ];
    if rest.split_whitespace().count() < 2 || CHAT.contains(&first.as_str()) {
        return None;
    }
    let candidate = format!("{lead} {}.", lower_first(rest));
    if !is_valid_soul_line(&candidate) {
        return None;
    }
    let object = lower_first(rest);
    Some(Note {
        file: NoteFile::Soul,
        key: format!("soul:{}", slug(&object, 4)),
        text: candidate,
    })
}

fn has_multiple_sentences(text: &str) -> bool {
    text.contains(". ") || text.contains("! ") || text.contains("? ")
}

/// True when `text` is a raw imperative task prompt, tool call/instruction,
/// QA check, or execution redirect that must never become a lasting `SOUL.md`
/// identity line or curated memory note.
pub fn is_imperative_task_prompt(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.starts_with('/')
        || trimmed.starts_with("$ ")
        || trimmed.starts_with("HOST_")
        || trimmed.starts_with("VERIFY_")
        || lower.starts_with("new direction:")
        || lower.starts_with("previous ask:")
        || lower.starts_with("user_fact:")
        || trimmed.contains('`')
    {
        return true;
    }
    const TASK_PHRASES: &[&str] = &[
        "don't just plan",
        "dont just plan",
        "do not just plan",
        "stop planning",
        "actually investigate",
        "investigate my machine",
        "drive the desktop",
        "summarize when done",
        "report when done",
        "let me know when done",
        "when done",
        "with your tools",
        "use your tools",
        "computer-use",
        "computer use",
        "look_at_screen",
        "shell command",
        "terminal command",
        "command line",
        "run the shell",
        "run a shell",
        "qa check",
        "sanity check",
        "test prompt",
        "reply with just",
        "reply with only",
        "respond with just",
        "respond with only",
        "answer with just",
        "answer with only",
        "output only",
        "say hi in one",
        "say hello in one",
        "continue working",
        "working that card",
        "read the card",
        "keep going",
        "you stopped",
        "finish the task",
        "do it now",
        "do this now",
        "right now",
        "take a screenshot",
        "check the logs",
        "edit the file",
        "edit files",
        "open a pr",
        "pull request",
        "push to main",
        "push to origin",
        "generate the images",
        "tool call",
    ];
    if TASK_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // Em-dash or double-dash followed by an action directive ("Don't just plan — ...").
    if (trimmed.contains(" — ") || trimmed.contains(" -- "))
        && (lower.contains("plan")
            || lower.contains("tool")
            || lower.contains("desktop")
            || lower.contains("machine")
            || lower.contains("run ")
            || lower.contains("investigate")
            || lower.contains("drive "))
    {
        return true;
    }
    // Tooling, CLI, code, and file-extension tokens that never belong in SOUL/curated notes
    // when paired with an imperative or standalone command.
    const TOOL_TOKENS: &[&str] = &[
        "cargo",
        "rustc",
        "clippy",
        "rustfmt",
        "npm",
        "pnpm",
        "yarn",
        "vitest",
        "pytest",
        "git",
        "bash",
        "powershell",
        "pwsh",
        "cmd.exe",
        "docker",
        "kubectl",
        "worktree",
        "mcp",
        "stdout",
        "stderr",
    ];
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| TOOL_TOKENS.contains(w)) {
        return true;
    }
    if has_path_or_url_or_code_ext(trimmed, &lower) {
        return true;
    }
    starts_with_task_imperative(&lower)
}

fn has_path_or_url_or_code_ext(trimmed: &str, lower: &str) -> bool {
    if lower.contains("http://") || lower.contains("https://") {
        return true;
    }
    if trimmed.split_whitespace().any(|tok| {
        let b = tok.as_bytes();
        let has_drive = b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/');
        let has_rooted = tok.starts_with("~/")
            || tok.starts_with("/home/")
            || tok.starts_with("/Users/")
            || tok.starts_with("/mnt/")
            || tok.starts_with("/etc/")
            || tok.starts_with("/tmp/")
            || tok.starts_with("src/");
        let deep = tok.chars().filter(|c| matches!(c, '/' | '\\')).count() >= 2;
        has_drive || has_rooted || deep
    }) {
        return true;
    }
    const CODE_EXTS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".py", ".toml", ".json", ".yaml", ".yml", ".sh",
        ".ps1", ".exe", ".dll",
    ];
    lower.split_whitespace().any(|tok| {
        let clean = tok.trim_end_matches(['.', ',', ';', ':', ')', ']', '"', '\'']);
        CODE_EXTS.iter().any(|ext| clean.ends_with(ext))
    })
}

fn starts_with_task_imperative(lower: &str) -> bool {
    let mut s = lower.trim();
    for lead in [
        "please ",
        "ok, ",
        "okay, ",
        "hey, ",
        "also, ",
        "btw, ",
        "fyi, ",
        "don't ",
        "dont ",
        "do not ",
        "never ",
        "always ",
        "from now on, ",
        "from now on ",
        "stop ",
        "quit ",
        "just ",
        "actually ",
    ] {
        if let Some(rest) = s.strip_prefix(lead) {
            s = rest.trim_start();
        }
    }
    const TASK_VERBS: &[&str] = &[
        "run ",
        "execute ",
        "invoke ",
        "use your ",
        "click ",
        "scroll ",
        "press ",
        "inspect ",
        "investigate ",
        "scan ",
        "patch ",
        "commit ",
        "compile ",
        "deploy ",
        "install ",
        "delete ",
        "generate ",
        "fetch ",
        "download ",
        "drive ",
        "continue ",
        "verify ",
    ];
    TASK_VERBS.iter().any(|v| s.starts_with(v))
}

/// True when `text` is casual banter, greeting, or noisy raw chat chatter
/// rather than a durable user fact or curated memory note.
pub fn is_noisy_chat_chatter(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_greeting_chitchat(trimmed) {
        return true;
    }
    let clean = trimmed
        .to_ascii_lowercase()
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && !c.is_whitespace())
        .to_string();
    if matches!(
        clean.as_str(),
        "lol"
            | "lmao"
            | "rofl"
            | "haha"
            | "hahaha"
            | "hehe"
            | "sup"
            | "sup girl"
            | "hey baby"
            | "hey baby girl"
            | "baby girl"
            | "living the dream"
            | "same just living the dream"
            | "its all good"
            | "it's all good"
            | "all good"
            | "look there"
            | "ok"
            | "okay"
            | "k"
            | "kk"
            | "thx"
            | "thanks"
            | "thank you"
            | "cool"
            | "nice"
            | "bet"
            | "word"
            | "yo"
            | "bruh"
            | "bro"
            | "dude"
            | "never mind"
            | "nevermind"
    ) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("sup girl")
        || lower.contains("baby girl")
        || lower.contains("living the dream")
        || lower.starts_with("sooo how are you")
        || lower.starts_with("soo how are you")
}

/// True when `text` violates the `SOUL.md` semantic boundary (imperative task
/// prompts, tool directives, QA checks, noisy chitchat, secrets, or adult text).
pub fn is_disallowed_soul_line(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    !crate::is_plain_text(trimmed)
        || crate::redact_secrets(trimmed) != trimmed
        || redact_recall(trimmed).0 != trimmed
        || adult_guard::check(trimmed) != Risk::Clean
        || is_imperative_task_prompt(trimmed)
        || is_noisy_chat_chatter(trimmed)
}

/// Positive semantic check: true when `text` expresses assistant identity,
/// tone, voice, persona, or communication style/formatting preferences.
pub fn has_soul_style_signal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const STYLE_WORDS: &[&str] = &[
        "tone",
        "voice",
        "persona",
        "personality",
        "style",
        "vibe",
        "mood",
        "manner",
        "attitude",
        "character",
        "humor",
        "humour",
        "joke",
        "jokes",
        "joking",
        "playful",
        "playfully",
        "sarcastic",
        "sarcasm",
        "snark",
        "snarky",
        "witty",
        "wit",
        "dry",
        "warm",
        "friendly",
        "kind",
        "gentle",
        "calm",
        "chill",
        "casual",
        "formal",
        "informal",
        "polite",
        "discreet",
        "blunt",
        "direct",
        "honest",
        "candid",
        "straightforward",
        "plain",
        "plainly",
        "crisp",
        "neutral",
        "professional",
        "serious",
        "cheerful",
        "encouraging",
        "patient",
        "respectful",
        "empathetic",
        "enthusiastic",
        "nerdy",
        "brief",
        "briefly",
        "concise",
        "concisely",
        "short",
        "shorter",
        "terse",
        "tersely",
        "succinct",
        "compact",
        "verbose",
        "chatty",
        "wordy",
        "length",
        "lengthy",
        "filler",
        "fluff",
        "preamble",
        "ramble",
        "rambling",
        "bullet",
        "bullets",
        "list",
        "lists",
        "heading",
        "headings",
        "markdown",
        "prose",
        "paragraph",
        "paragraphs",
        "sentence",
        "sentences",
        "line",
        "lines",
        "emoji",
        "emojis",
        "emoticon",
        "emoticons",
        "punctuation",
        "slang",
        "jargon",
        "swearing",
        "profanity",
        "cursing",
        "reply",
        "replies",
        "respond",
        "response",
        "responses",
        "answer",
        "answers",
        "speak",
        "speaks",
        "speaking",
        "talk",
        "talks",
        "talking",
        "sound",
        "sounds",
        "sounding",
        "phrase",
        "phrasing",
        "wording",
        "language",
        "english",
        "spanish",
        "french",
        "german",
        "japanese",
        "chinese",
        "address",
        "greet",
        "greeting",
        "greetings",
        "sign-off",
        "signoff",
        "sign-offs",
        "wrap-up",
        "apologize",
        "apologise",
        "apologies",
        "sorry",
        "flatter",
        "flattery",
        "sycophantic",
        "sycophancy",
        "praise",
        "sugarcoat",
        "hedge",
        "hedging",
        "disclaimer",
        "disclaimers",
        "moralize",
        "moralizing",
        "lecture",
        "lecturing",
        "preach",
        "preachy",
        "question",
        "questions",
        "follow-up",
        "followup",
        "tease",
        "teasing",
        "roast",
        "flirt",
        "exclamation",
        "truth",
        "summaries",
        "summary",
    ];
    lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .any(|tok| !tok.is_empty() && STYLE_WORDS.contains(&tok))
}

/// Strict boundary guard for any new note proposed or written to `SOUL.md`:
/// must be safe, single-line plain text, not an imperative task/tool/QA/chat
/// line, and must express assistant identity, tone, voice, or style.
pub fn is_valid_soul_line(text: &str) -> bool {
    is_safe_note_text(text) && !is_disallowed_soul_line(text) && has_soul_style_signal(text)
}

/// Sanitize existing `SOUL.md` markdown content on read, stripping any legacy
/// imperative task prompts, tool commands, QA checks, or raw chat chatter
/// while preserving headings, valid tone/persona guidelines, and formatting.
pub fn sanitize_soul_markdown(doc: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut has_content = false;
    for raw_line in doc.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if kept.last().is_some_and(|l| !l.trim().is_empty()) {
                kept.push("");
            }
            continue;
        }
        if trimmed.starts_with('#') {
            kept.push(raw_line);
            continue;
        }
        let body = strip_bullet_prefix(trimmed);
        if is_disallowed_soul_line(body) {
            continue;
        }
        has_content = true;
        kept.push(raw_line);
    }
    if !has_content {
        return String::new();
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    kept.join("\n")
}

fn strip_bullet_prefix(trimmed: &str) -> &str {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        return rest.trim();
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        if let Some(after) = trimmed[digits..]
            .strip_prefix(". ")
            .or_else(|| trimmed[digits..].strip_prefix(") "))
        {
            return after.trim();
        }
    }
    trimmed
}

/// First-person facts about the user, rewritten in the third person.
fn user_note(lower: &str, body: &str) -> Option<Note> {
    // (prefix, rewrite, slot). A slot keeps one line per topic.
    const RULES: [(&str, &str, Option<&str>); 16] = [
        ("my name is ", "Name: ", Some("name")),
        ("call me ", "Name: ", Some("name")),
        ("my job is ", "Job: ", Some("job")),
        ("i work as ", "Works as ", Some("job")),
        ("i work at ", "Works at ", Some("job")),
        ("i work in ", "Works in ", Some("job")),
        ("i'm a ", "Is a ", None),
        ("i'm an ", "Is an ", None),
        ("i am a ", "Is a ", None),
        ("i am an ", "Is an ", None),
        ("i prefer ", "Prefers ", None),
        ("i like ", "Likes ", None),
        ("i love ", "Loves ", None),
        ("i hate ", "Dislikes ", None),
        ("i play ", "Plays ", None),
        ("i use ", "Uses ", None),
    ];
    for (prefix, rewrite, slot) in RULES {
        let Some(rest) = strip_any(lower, body, &[prefix]) else {
            continue;
        };
        let rest = sentence(rest);
        let rest = rest.trim_end_matches('.');
        let first = rest
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        // "I like that" or "I love you" is a reaction, not a fact.
        const VAGUE: [&str; 9] = [
            "it", "that", "this", "these", "those", "them", "you", "your", "how",
        ];
        if rest.is_empty()
            || rest.split_whitespace().count() > 20
            || VAGUE.contains(&first.as_str())
            || is_noisy_chat_chatter(rest)
            || is_imperative_task_prompt(rest)
        {
            return None;
        }
        let rest_lower = rest.to_ascii_lowercase();
        let key = match slot {
            Some(slot) => format!("user:{slot}"),
            None if mentions_replies(&rest_lower) => "user:replies".into(),
            None => format!(
                "user:{}:{}",
                rewrite
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase(),
                slug(rest, 3)
            ),
        };
        return Some(Note {
            file: NoteFile::User,
            key,
            text: format!("{rewrite}{rest}."),
        });
    }
    None
}

fn mentions_replies(lower: &str) -> bool {
    ["replies", "answers", "responses"]
        .iter()
        .any(|w| lower.split(|c: char| !c.is_alphanumeric()).any(|t| t == *w))
}

/// Drop a polite or chatty lead-in ("please", "ok,", "hey,").
fn strip_lead(msg: &str) -> &str {
    let mut s = msg;
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(rest) = [
            "please ", "ok, ", "okay, ", "hey, ", "also, ", "btw, ", "fyi, ",
        ]
        .iter()
        .find_map(|p| lower.starts_with(p).then(|| &s[p.len()..])) else {
            return s.trim();
        };
        s = rest.trim_start();
    }
}

/// `body` without the first of `prefixes` that `lower` starts with. `lower`
/// is `body` ASCII-lowercased, so byte offsets match.
fn strip_any<'a>(lower: &str, body: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find(|p| lower.starts_with(*p))
        .map(|p| body[p.len()..].trim())
}

/// One clean sentence: trimmed, a trailing `!` or `.` folded to one `.`-less
/// clause, and its first letter as typed.
fn sentence(text: &str) -> String {
    text.trim()
        .trim_end_matches(['!', '.', ' '])
        .trim()
        .to_string()
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        // Keep "I", acronyms and names as typed.
        Some(c)
            if c.is_ascii_uppercase() && chars.next().is_some_and(|n| n.is_ascii_lowercase()) =>
        {
            let mut out = c.to_ascii_lowercase().to_string();
            out.push_str(&text[1..]);
            out
        }
        _ => text.to_string(),
    }
}

fn slug(text: &str, words: usize) -> String {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 2 && !matches!(*w, "the" | "an" | "my" | "me" | "to" | "of"))
        .take(words)
        .collect::<Vec<_>>()
        .join("-")
}

/// The key of a line already in a file, so a new note can replace it.
pub fn line_key(file: NoteFile, line: &str) -> Option<String> {
    let text = line.trim().strip_prefix("- ")?.trim();
    match file {
        NoteFile::Memory => {
            let text = text.split_once(": ").map_or(text, |(date, rest)| {
                if date.len() == 10 && date.as_bytes()[4] == b'-' {
                    rest
                } else {
                    text
                }
            });
            Some(format!("memory:{}", slug(text, 6)))
        }
        NoteFile::Soul => {
            let rest = text
                .strip_prefix("Don't ")
                .or_else(|| text.strip_prefix("Always "))?;
            Some(format!("soul:{}", slug(rest.trim_end_matches('.'), 4)))
        }
        NoteFile::User => {
            if text.starts_with("Name: ") {
                return Some("user:name".into());
            }
            if ["Job: ", "Works as ", "Works at ", "Works in "]
                .iter()
                .any(|p| text.starts_with(p))
            {
                return Some("user:job".into());
            }
            let (verb, rest) = text.split_once(' ')?;
            let rest = rest.trim_end_matches('.');
            if mentions_replies(&rest.to_ascii_lowercase()) {
                return Some("user:replies".into());
            }
            Some(format!(
                "user:{}:{}",
                verb.to_ascii_lowercase(),
                slug(rest, 3)
            ))
        }
    }
}

/// Lines the old reflect copied into MEMORY.md straight from chat: plain
/// sentences, not headings, bullets, numbered items or quotes, and not a line
/// of `seed` (the starter template). Like the old reflect's filter
/// (`fact_candidates_from`), slash commands and `HOST_`/`VERIFY_` lines are
/// never counted. The learning loop writes dated bullets instead.
pub fn raw_chat_lines(memory_md: &str, seed: &str) -> Vec<String> {
    let template: Vec<&str> = seed.lines().map(str::trim).collect();
    let mut out: Vec<String> = Vec::new();
    for line in memory_md.lines().map(str::trim) {
        let structured = line.is_empty()
            || line.starts_with(['#', '-', '*', '>', '|', '`', '+', '/'])
            || line.starts_with("HOST_")
            || line.starts_with("VERIFY_")
            || is_numbered_item(line)
            || template.contains(&line);
        if structured || line.len() >= 200 || !is_plain_text(line) {
            continue;
        }
        if crate::learning::is_durable_fact(line) && !out.iter().any(|l| l == line) {
            out.push(line.to_string());
        }
    }
    out
}

/// `1. Keep this` or `2) Keep this`: a numbered list item, not chat.
fn is_numbered_item(line: &str) -> bool {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && matches!(line[digits..].chars().next(), Some('.' | ')'))
}

/// `memory_md` without the lines in `drop` (compared trimmed).
pub fn without_lines(memory_md: &str, drop: &[String]) -> String {
    memory_md
        .split_inclusive('\n')
        .filter(|l| !drop.iter().any(|d| d == l.trim()))
        .collect()
}

/// Whether `doc` is still the first-run template (or empty).
pub fn is_placeholder(doc: &str) -> bool {
    let body: Vec<&str> = doc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    body.is_empty() || (body.len() == 1 && body[0].ends_with("Edit this."))
}

/// Write `notes` for `file` into `doc`: replace the line with the same key,
/// else append. A placeholder template is replaced by the heading. MEMORY.md
/// lines carry `day` (`YYYY-MM-DD`). `diff` lists the lines written.
pub fn apply_notes(doc: &str, file: NoteFile, notes: &[Note], day: &str) -> MemoryEdit {
    let mut lines: Vec<String> = if is_placeholder(doc) {
        vec![file.heading().to_string(), String::new()]
    } else {
        doc.lines().map(str::to_string).collect()
    };
    let mut diff = Vec::new();
    for note in notes.iter().filter(|n| n.file == file) {
        let allowed = match file {
            NoteFile::Soul => is_valid_soul_line(&note.text),
            NoteFile::User | NoteFile::Memory => {
                is_safe_note_text(&note.text)
                    && !is_noisy_chat_chatter(&note.text)
                    && !is_imperative_task_prompt(&note.text)
            }
        };
        if !allowed {
            continue;
        }
        let line = match file {
            NoteFile::Memory => format!("- {day}: {}", note.text),
            _ => format!("- {}", note.text),
        };
        let same = |l: &String| line_key(file, l).as_deref() == Some(note.key.as_str());
        if let Some(old) = lines.iter_mut().find(|l| same(l)) {
            let unchanged = match file {
                NoteFile::Memory => true,
                _ => *old == line,
            };
            if unchanged {
                continue;
            }
            diff.push(format!("~ {line}"));
            *old = line;
        } else {
            diff.push(format!("+ {line}"));
            lines.push(line);
        }
    }
    if diff.is_empty() {
        return MemoryEdit {
            next: doc.to_string(),
            diff: String::new(),
        };
    }
    let mut next = lines.join("\n");
    next.push('\n');
    MemoryEdit {
        next,
        diff: diff.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_raw_chat_lines_are_found_and_only_they_are_dropped() {
        let seed = "# Memory\n\nLong-term notes.\n";
        let memory = "# Memory\n\nLong-term notes.\n- 2026-10-28: the spare key is under the planter\nI prefer the harbor light on at night\n> a quote I kept\nI prefer the harbor light on at night\nhello\n1. Keep the boat keys on the hook\n2) Water the plants on Sunday\n/remember the dentist on Friday\nHOST_NOTE keep the router on\nVERIFY_ the backup runs nightly\n";
        let raw = raw_chat_lines(memory, seed);
        assert_eq!(
            raw,
            vec!["I prefer the harbor light on at night".to_string()]
        );
        assert_eq!(
            without_lines(memory, &raw),
            "# Memory\n\nLong-term notes.\n- 2026-10-28: the spare key is under the planter\n> a quote I kept\nhello\n1. Keep the boat keys on the hook\n2) Water the plants on Sunday\n/remember the dentist on Friday\nHOST_NOTE keep the router on\nVERIFY_ the backup runs nightly\n"
        );
        assert!(
            raw_chat_lines(seed, seed).is_empty(),
            "the template alone has nothing to tidy"
        );
    }

    fn note(msg: &str) -> Option<(NoteFile, String, String)> {
        note_from_message(msg).map(|n| (n.file, n.key, n.text))
    }

    #[test]
    fn user_facts_become_third_person_lines() {
        assert_eq!(
            note("My name is Sam"),
            Some((NoteFile::User, "user:name".into(), "Name: Sam.".into()))
        );
        assert_eq!(
            note("I'm a night-shift nurse."),
            Some((
                NoteFile::User,
                "user:is:night-shift-nurse".into(),
                "Is a night-shift nurse.".into()
            ))
        );
        assert_eq!(
            note("I work as a line cook"),
            Some((
                NoteFile::User,
                "user:job".into(),
                "Works as a line cook.".into()
            ))
        );
        assert_eq!(
            note("I like short replies with bullet points"),
            Some((
                NoteFile::User,
                "user:replies".into(),
                "Likes short replies with bullet points.".into()
            ))
        );
        assert_eq!(
            note("I play Hades on the Steam Deck"),
            Some((
                NoteFile::User,
                "user:plays:hades-on-steam".into(),
                "Plays Hades on the Steam Deck.".into()
            ))
        );
    }

    #[test]
    fn corrections_go_to_soul() {
        assert_eq!(
            note("please don't use emoji in replies"),
            Some((
                NoteFile::Soul,
                "soul:use-emoji-in-replies".into(),
                "Don't use emoji in replies.".into()
            ))
        );
        assert_eq!(
            note("Always use emoji in replies!"),
            Some((
                NoteFile::Soul,
                "soul:use-emoji-in-replies".into(),
                "Always use emoji in replies.".into()
            ))
        );
        assert_eq!(note("stop"), None);
    }

    #[test]
    fn remember_goes_to_memory() {
        assert_eq!(
            note("remember that the router password lives in the blue notebook"),
            Some((
                NoteFile::Memory,
                "memory:router-password-lives-in-blue-notebook".into(),
                "the router password lives in the blue notebook".into()
            ))
        );
    }

    #[test]
    fn raw_chat_never_becomes_a_note() {
        for msg in [
            "hi",
            "how are you",
            "what's the weather tomorrow?",
            "fix the build script and push it",
            "can you summarize this article for me",
            "/remember x",
            "I use token sk-abcdefghijklmnopqrstuv for the api",
            "line one\nline two",
            "I like that",
            "don't worry about it",
            "never mind",
            &format!("I like {}", "long ".repeat(60)),
        ] {
            assert_eq!(note(msg), None, "{msg}");
        }
    }

    #[test]
    fn a_newer_note_replaces_the_old_line_and_a_template_is_cleared() {
        let seed = "# User\n\nWho you are. Edit this.\n";
        assert!(is_placeholder(seed));
        let n1 = note_from_message("my name is Alex").unwrap();
        let first = apply_notes(seed, NoteFile::User, &[n1], "2026-10-29");
        assert_eq!(first.next, "# User\n\n- Name: Alex.\n");
        assert_eq!(first.diff, "+ - Name: Alex.");
        assert!(!is_placeholder(&first.next));

        let n2 = note_from_message("call me Sam").unwrap();
        let n3 = note_from_message("I play chess").unwrap();
        let second = apply_notes(&first.next, NoteFile::User, &[n2, n3], "2026-10-29");
        assert_eq!(second.next, "# User\n\n- Name: Sam.\n- Plays chess.\n");
        assert_eq!(second.diff, "~ - Name: Sam.\n+ - Plays chess.");

        let again = note_from_message("call me Sam").unwrap();
        let third = apply_notes(&second.next, NoteFile::User, &[again], "2026-10-30");
        assert_eq!(third.next, second.next);
        assert_eq!(third.diff, "");
    }

    #[test]
    fn soul_correction_flips_the_old_habit() {
        let doc = "# Soul\n\nCalm and brief.\n- Always use emoji in replies.\n";
        let flip = note_from_message("don't use emoji in replies").unwrap();
        let edit = apply_notes(doc, NoteFile::Soul, &[flip], "2026-10-29");
        assert_eq!(
            edit.next,
            "# Soul\n\nCalm and brief.\n- Don't use emoji in replies.\n"
        );
    }

    #[test]
    fn memory_lines_are_dated_and_kept_once() {
        let n = note_from_message("remember the spare key is under the planter").unwrap();
        let edit = apply_notes(
            "# Memory\n\nLong-term notes.\n",
            NoteFile::Memory,
            std::slice::from_ref(&n),
            "2026-10-29",
        );
        assert_eq!(
            edit.next,
            "# Memory\n\nLong-term notes.\n- 2026-10-29: the spare key is under the planter\n"
        );
        let again = apply_notes(&edit.next, NoteFile::Memory, &[n], "2026-10-30");
        assert_eq!(again.next, edit.next);
    }

    #[test]
    fn notes_for_another_file_are_ignored() {
        let soul = note_from_message("never use emoji in replies").unwrap();
        let edit = apply_notes(
            "# User\n\n- Plays chess.\n",
            NoteFile::User,
            &[soul],
            "2026-10-29",
        );
        assert_eq!(edit.next, "# User\n\n- Plays chess.\n");
        assert_eq!(edit.diff, "");
    }

    #[test]
    fn imperative_task_prompts_and_tool_commands_never_enter_soul() {
        for bad in [
            "Don't just plan — actually investigate my machine now with your tools. Summarize when done.",
            "Don't just plan — drive the desktop now with computer-use. Summarize when done.",
            "Please don't just plan - run the shell command and check the logs.",
            "Always run cargo test before replying.",
            "Never commit without running clippy.",
            "Always use your look_at_screen tool first.",
            "Never stop until you finish fixing the bug.",
            "Don't forget to check C:\\logs\\app.log",
            "Always summarize when done.",
            "From now on, reply with just the word ok.",
            "QA check: reply with just the word ok.",
            "Run the shell command ls -la",
            "sup girl",
            "lol",
            "same just living the dream",
            "Remember to run the shell command ls -la",
            "Note that QA check: reply with just the word ok.",
        ] {
            assert_eq!(note_from_message(bad), None, "must block: {bad}");
        }

        // Defense-in-depth: apply_notes also drops imperative notes targeting SOUL.md.
        let forged = Note {
            file: NoteFile::Soul,
            key: "soul:forged".into(),
            text: "Don't just plan — drive the desktop now with computer-use. Summarize when done."
                .into(),
        };
        let valid = Note {
            file: NoteFile::Soul,
            key: "soul:tone-brief".into(),
            text: "Always keep replies brief and direct.".into(),
        };
        let doc = "# Soul\n\n- Tone: playful. Light jokes, still helpful.\n";
        let edit = apply_notes(doc, NoteFile::Soul, &[forged, valid], "2026-12-02");
        assert!(
            !edit.next.contains("computer-use") && !edit.next.contains("just plan"),
            "{}",
            edit.next
        );
        assert!(
            edit.next.contains("Always keep replies brief and direct."),
            "{}",
            edit.next
        );
    }

    #[test]
    fn valid_soul_tone_and_style_guidelines_pass_cleanly() {
        for (input, expected) in [
            (
                "always keep replies brief and direct",
                "Always keep replies brief and direct.",
            ),
            ("please don't apologize so much", "Don't apologize so much."),
            (
                "never sound sycophantic in replies",
                "Don't sound sycophantic in replies.",
            ),
            ("from now on, speak plainly", "Always speak plainly."),
        ] {
            let n = note_from_message(input)
                .unwrap_or_else(|| panic!("expected soul note for {input}"));
            assert_eq!(n.file, NoteFile::Soul);
            assert_eq!(n.text, expected);
        }

        let polluted = "\
# Soul\n\n\
- Tone: playful. Light jokes, still helpful.\n\
- Don't just plan — actually investigate my machine now with your tools. Summarize when done.\n\
- Don't just plan — drive the desktop now with computer-use. Summarize when done.\n\
- Always keep summaries short.\n";
        let cleaned = sanitize_soul_markdown(polluted);
        assert!(
            cleaned.contains("Tone: playful. Light jokes, still helpful."),
            "{cleaned}"
        );
        assert!(
            cleaned.contains("Always keep summaries short."),
            "{cleaned}"
        );
        assert!(!cleaned.contains("just plan"), "{cleaned}");
        assert!(!cleaned.contains("computer-use"), "{cleaned}");
        assert!(!cleaned.contains("your tools"), "{cleaned}");

        // A file with only polluted lines under a heading sanitizes to empty.
        let only_bad = "# Soul\n\n- Don't just plan — drive the desktop now with computer-use.\n";
        assert_eq!(sanitize_soul_markdown(only_bad), "");
    }
}
