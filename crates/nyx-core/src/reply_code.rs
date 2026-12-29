//! Which parts of a model's reply are code.
//!
//! A tool call shown in a code block or between backticks is an example, and
//! showing one must never run a tool. Every reader of written calls uses the
//! rules here, so they agree on what an example is.

/// How thinking opens and closes in the text formats.
pub const PAIRS: [(&str, &str); 3] = [
    ("<think>", "</think>"),
    ("<|channel>thought", "<channel|>"),
    ("[THINK]", "[/THINK]"),
];

/// The `tag` at `at` stands between quotes: the model is talking about it.
pub fn quoted(text: &str, at: usize, tag: &str) -> bool {
    let quote = text[..at].chars().next_back();
    matches!(quote, Some('`' | '"' | '\'')) && text[at + tag.len()..].chars().next() == quote
}

/// Where the code that opens at `at` ends, or just past the backticks when
/// they open none.
pub fn after_code(text: &str, at: usize) -> usize {
    let ticks = marks_run(&text[at..]);
    let inside = at + ticks;
    let mark = &text[at..inside];
    let line = text[inside..].split('\n').next().unwrap_or("");
    if ticks >= 3 && !line.contains(mark) {
        return after_fence(text, at, mark, inside + line.len());
    }
    let before = text[..at].chars().next_back();
    if mark.starts_with('~') || (ticks == 1 && apostrophe(before, line.chars().next())) {
        return inside;
    }
    let paragraph = text[inside..].split("\n\n").next().unwrap_or("");
    let mut from = 0;
    while let Some(step) = paragraph[from..].find('`') {
        let end = from + step;
        let run = marks_run(&paragraph[end..]);
        let code = &paragraph[..end];
        from = end + run;
        // Code over several lines is an example only when it is all markup. A
        // stray backtick must not reach one in a later call's arguments.
        let whole = end <= line.len()
            || (code.trim_start().starts_with('<') && code.trim_end().ends_with('>'));
        if run == ticks && whole {
            return if thinking_open(&text[..at]) == Some(true) && leaves_thinking(code) {
                inside
            } else {
                inside + from
            };
        }
    }
    inside
}

/// One backtick between two letters is an apostrophe. Scripts that put no space
/// between words, such as Chinese, still open code there.
pub(crate) fn apostrophe(before: Option<char>, after: Option<char>) -> bool {
    let letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() && c < '\u{0E00}');
    letter(before) && letter(after)
}

/// Where the code block that `mark` opens at `at` ends. Its first line ends
/// at `from`.
fn after_fence(text: &str, at: usize, mark: &str, from: usize) -> usize {
    // A block can hold blocks of its own. When they don't add up, the first
    // closer ends it, or else the first line that could be one.
    let mut first = None;
    let mut last = None;
    let mut maybe = None;
    let mut depth = 1;
    let mut line_at = from;
    for line in text[from..].split_inclusive('\n') {
        let words = line.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        if words.starts_with(mark) {
            let run = marks_run(words);
            let end = line_at + line.len() - words.len() + run;
            if names_language(&words[run..]) {
                depth += 1;
                if maybe.is_none() && could_be_words(&words[run..]) {
                    maybe = Some(end);
                }
            } else {
                depth -= 1;
                first = first.or(Some(end));
                if depth == 0 {
                    last = Some(end);
                    break;
                }
            }
        }
        line_at += line.len();
    }
    let close = last.or(first).or(maybe);
    // A block left open in the thinking ends with the thinking. When no tag
    // says it is open, a block whose own marks add up is an example.
    let end = close.unwrap_or(text.len());
    if thinking_open(&text[..at]).unwrap_or(last.is_none()) {
        if let Some(left) = orphan_end(&text[from..end]) {
            return from + left;
        }
    }
    // After words, marks that nothing closes are only marks.
    let divider = mark.starts_with('~') && text[at + mark.len()..from].trim().is_empty();
    if close.is_none() && (divider || !starts_line(text, at)) {
        return at + mark.len();
    }
    end
}

/// What follows the marks of a code block names its language, so the block
/// opens here. After a closer come nothing, a tag or a sentence.
fn names_language(after: &str) -> bool {
    let word = after.trim();
    word.starts_with(char::is_alphanumeric)
        && !word.ends_with([':', '.', ',', ';', '!', '?'])
        && (!after.starts_with(' ') || !word.contains(char::is_whitespace))
}

/// What follows the marks can also be the reply going on: `Done`, `Now I read`.
fn could_be_words(after: &str) -> bool {
    let word = after.trim();
    let capital = word.starts_with(char::is_uppercase) && word.contains(char::is_lowercase);
    let settings = word.contains(['=', '{', '.', '/']);
    !settings && (capital || word.contains(char::is_whitespace))
}

/// How many of the same mark `text` starts with.
fn marks_run(text: &str) -> usize {
    let mark = text.chars().next().unwrap_or('`');
    text.len() - text.trim_start_matches(mark).len()
}

/// Whether thinking is still open after `before`. With no tag there, nothing
/// says: some templates open it in the prompt.
fn thinking_open(before: &str) -> Option<bool> {
    let last = |tags: fn(&(&'static str, &'static str)) -> &'static str| {
        PAIRS
            .iter()
            .filter_map(|pair| before.rfind(tags(pair)))
            .max()
    };
    let (open, close) = (last(|pair| pair.0), last(|pair| pair.1));
    (open.is_some() || close.is_some()).then_some(open > close)
}

/// Where thinking closes in `code` without having opened there.
fn orphan_end(code: &str) -> Option<usize> {
    let ends = PAIRS.iter().filter_map(|(open, close)| {
        let mut ends = code.match_indices(close).map(|(at, _)| at);
        let end = ends.find(|&at| !quoted(code, at, close))?;
        (!code[..end].contains(open)).then_some(end)
    });
    ends.min()
}

/// Thinking closes in `code` and did not open there. Code that only names the
/// closer doesn't count.
fn leaves_thinking(code: &str) -> bool {
    PAIRS
        .iter()
        .any(|(open, close)| code.contains(close) && !code.contains(open) && code.trim() != *close)
}

/// Only blank space, or the edge of a thinking block, stands before `at` on
/// its line.
pub fn starts_line(text: &str, at: usize) -> bool {
    let line = text[..at].rsplit('\n').next().unwrap_or("").trim_end();
    line.is_empty()
        || PAIRS
            .iter()
            .any(|(open, close)| line.ends_with(open) || line.ends_with(close))
}
