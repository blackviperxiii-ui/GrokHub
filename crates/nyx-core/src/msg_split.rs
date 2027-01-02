//! Shared message splitter for chat channels with per-message character limits
//! (Telegram 4096, Discord 2000).
//!
//! Splits on Unicode scalar values (`.chars().count()`), prefers paragraph
//! breaks (blank lines), then line breaks, then spaces, and only splits inside
//! a word when a single word exceeds the limit. Markdown fenced code blocks are
//! kept intact whenever they fit in one part; when a single block exceeds the
//! limit, it is closed at the end of the part and reopened with the same fence
//! and language tag at the start of the next part. Multi-part replies are
//! prefixed with `(i/n) ` counted inside `max_chars`.

/// Split `text` into ordered parts, each at most `max_chars` Unicode characters.
///
/// An answer within `max_chars` is returned as a single unchanged element with
/// no part-number prefix. When split into two or more parts, each part is
/// prefixed with `"(i/n) "` and that prefix is counted inside `max_chars`.
pub fn split_message(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 || text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }

    let segments = parse_segments(text);
    let total_chars = text.chars().count();
    let mut assumed_total = total_chars.div_ceil(max_chars).max(2);

    for _ in 0..16 {
        let Some(raw_parts) = split_segments(&segments, max_chars, assumed_total) else {
            return split_raw_chunks(text, max_chars);
        };
        let n = raw_parts.len();
        if n <= 1 {
            return vec![text.to_string()];
        }
        let all_fit = raw_parts
            .iter()
            .enumerate()
            .all(|(i, body)| prefix_len(i + 1, n) + body.chars().count() <= max_chars);
        if all_fit {
            return raw_parts
                .into_iter()
                .enumerate()
                .map(|(i, body)| format!("({}/{n}) {body}", i + 1))
                .collect();
        }
        assumed_total = n.max(assumed_total + 1);
    }

    // Final defensive fallback if fixed-point iterations ever fail to settle.
    split_raw_chunks(text, max_chars)
}

fn digit_count(mut n: usize) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

/// Character length of `"(index/total) "`.
fn prefix_len(index: usize, total: usize) -> usize {
    1 + digit_count(index) + 1 + digit_count(total) + 2
}

fn part_budget(index: usize, max_chars: usize, assumed_total: usize) -> Option<usize> {
    let p = prefix_len(index, assumed_total.max(index));
    let budget = max_chars.saturating_sub(p);
    (budget > 0).then_some(budget)
}

fn nth_char_byte(s: &str, max_chars: usize) -> usize {
    if max_chars == 0 {
        return 0;
    }
    s.char_indices()
        .nth(max_chars)
        .map_or(s.len(), |(idx, _)| idx)
}

fn split_raw_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 || text.is_empty() {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut rem = text;
    while !rem.is_empty() {
        let cut = nth_char_byte(rem, max_chars);
        if cut == 0 {
            break;
        }
        out.push(rem[..cut].to_string());
        rem = &rem[cut..];
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FenceBlock<'a> {
    /// Opening fence line without trailing line ending (e.g. ``"```rust"``).
    open_line: &'a str,
    /// Trailing line ending after `open_line` (`"\n"` or `"\r\n"`).
    open_nl: &'a str,
    /// Number of backticks in the opening fence (at least 3).
    open_ticks: usize,
    /// Verbatim body between the opening line ending and the closing fence line (or EOF).
    body: &'a str,
    /// Closing fence line without any trailing line ending after it, if closed.
    close_line: Option<&'a str>,
    /// Verbatim slice covering the whole fence block (excluding any newline after `close_line`).
    raw: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Segment<'a> {
    Plain(&'a str),
    Fence(FenceBlock<'a>),
}

/// Find the byte end of the line starting at `pos` (excluding `\r\n` or `\n`)
/// and the line ending slice itself (`""` at EOF).
fn scan_line(text: &str, pos: usize) -> (&str, &str, usize) {
    let rest = &text[pos..];
    if let Some(rel) = rest.find('\n') {
        let line_end = pos + rel;
        if rel > 0 && rest.as_bytes()[rel - 1] == b'\r' {
            (&text[pos..line_end - 1], "\r\n", line_end + 1)
        } else {
            (&text[pos..line_end], "\n", line_end + 1)
        }
    } else {
        (rest, "", text.len())
    }
}

/// If `line` opens a backtick fenced code block (0-3 spaces, 3+ backticks, no
/// backticks in the info string), return the backtick count.
fn opening_fence_ticks(line: &str) -> Option<usize> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let after_spaces = &line[leading_spaces..];
    let ticks = after_spaces.bytes().take_while(|&b| b == b'`').count();
    if ticks < 3 {
        return None;
    }
    let info = &after_spaces[ticks..];
    if info.contains('`') {
        return None;
    }
    Some(ticks)
}

/// If `line` closes a backtick fence of width `open_ticks` (0-3 spaces, at least
/// `open_ticks` backticks, optional trailing spaces/tabs), return `true`.
fn is_closing_fence(line: &str, open_ticks: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let after_spaces = &line[leading_spaces..];
    let ticks = after_spaces.bytes().take_while(|&b| b == b'`').count();
    if ticks < open_ticks {
        return false;
    }
    after_spaces[ticks..]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// Partition `text` into contiguous plain and fenced-code segments with no bytes dropped.
fn parse_segments(text: &str) -> Vec<Segment<'_>> {
    let mut segments = Vec::new();
    let mut plain_start = 0usize;
    let mut pos = 0usize;

    while pos < text.len() {
        let (line, nl, next_pos) = scan_line(text, pos);
        if !nl.is_empty() {
            if let Some(open_ticks) = opening_fence_ticks(line) {
                if plain_start < pos {
                    segments.push(Segment::Plain(&text[plain_start..pos]));
                }
                let fence_start = pos;
                let body_start = next_pos;
                let mut scan = next_pos;
                let mut close_line = None;
                let mut body_end = text.len();
                let mut fence_end = text.len();

                while scan < text.len() {
                    let (inner_line, inner_nl, inner_next) = scan_line(text, scan);
                    if is_closing_fence(inner_line, open_ticks) {
                        body_end = scan;
                        fence_end = scan + inner_line.len();
                        close_line = Some(inner_line);
                        // Leave any trailing newline after the closing fence in the next Plain segment.
                        let _ = inner_nl;
                        break;
                    }
                    scan = inner_next;
                }

                segments.push(Segment::Fence(FenceBlock {
                    open_line: line,
                    open_nl: nl,
                    open_ticks,
                    body: &text[body_start..body_end],
                    close_line,
                    raw: &text[fence_start..fence_end],
                }));
                plain_start = fence_end;
                pos = fence_end;
                continue;
            }
        }
        pos = next_pos;
    }

    if plain_start < text.len() {
        segments.push(Segment::Plain(&text[plain_start..]));
    }
    segments
}

/// Find the byte offset just after the last occurrence of `needle` in `prefix`
/// whose preceding slice is allowed by `allow_ws_only`.
fn last_delim_end(prefix: &str, needle: &str, allow_ws_only: bool) -> Option<usize> {
    let mut search_end = prefix.len();
    while let Some(idx) = prefix[..search_end].rfind(needle) {
        let end = idx + needle.len();
        if end > 0 && (allow_ws_only || !prefix[..end].trim().is_empty()) {
            return Some(end);
        }
        if idx == 0 {
            break;
        }
        search_end = idx;
    }
    None
}

fn last_blank_line_end(prefix: &str, allow_ws_only: bool) -> Option<usize> {
    let lf = last_delim_end(prefix, "\n\n", allow_ws_only);
    let crlf = last_delim_end(prefix, "\r\n\r\n", allow_ws_only);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Find the preferred split boundary inside the first `max_chars` characters of `s`:
/// blank line (`\n\n` or `\r\n\r\n`), then line break (`\n`), then space (`' '`).
fn find_split_byte(s: &str, max_chars: usize, allow_ws_only: bool) -> Option<usize> {
    if max_chars == 0 {
        return None;
    }
    let limit = nth_char_byte(s, max_chars);
    let prefix = &s[..limit];
    if let Some(end) = last_blank_line_end(prefix, allow_ws_only) {
        return Some(end);
    }
    if let Some(end) = last_delim_end(prefix, "\n", allow_ws_only) {
        return Some(end);
    }
    last_delim_end(prefix, " ", allow_ws_only)
}

fn first_line_chars(s: &str) -> usize {
    match s.find('\n') {
        Some(idx) => s[..=idx].chars().count(),
        None => s.chars().count(),
    }
}

fn flush(parts: &mut Vec<String>, current: &mut String, current_chars: &mut usize) {
    if !current.is_empty() {
        parts.push(std::mem::take(current));
        *current_chars = 0;
    }
}

fn split_plain(
    mut rem: &str,
    max_chars: usize,
    assumed_total: usize,
    parts: &mut Vec<String>,
    current: &mut String,
    current_chars: &mut usize,
) -> Option<()> {
    while !rem.is_empty() {
        let budget = part_budget(parts.len() + 1, max_chars, assumed_total)?;
        let avail = budget.saturating_sub(*current_chars);
        let rem_chars = rem.chars().count();
        if rem_chars <= avail {
            current.push_str(rem);
            *current_chars += rem_chars;
            break;
        }
        if avail == 0 {
            flush(parts, current, current_chars);
            continue;
        }
        if let Some(cut) = find_split_byte(rem, avail, !current.is_empty()) {
            current.push_str(&rem[..cut]);
            *current_chars += rem[..cut].chars().count();
            flush(parts, current, current_chars);
            rem = &rem[cut..];
        } else if !current.is_empty() {
            flush(parts, current, current_chars);
        } else {
            let cut = nth_char_byte(rem, avail);
            if cut == 0 {
                return None;
            }
            parts.push(rem[..cut].to_string());
            rem = &rem[cut..];
        }
    }
    Some(())
}

fn split_fence(
    block: FenceBlock<'_>,
    max_chars: usize,
    assumed_total: usize,
    parts: &mut Vec<String>,
    current: &mut String,
    current_chars: &mut usize,
) -> Option<()> {
    let raw_chars = block.raw.chars().count();
    let budget = part_budget(parts.len() + 1, max_chars, assumed_total)?;

    // Case 1: entire fenced block fits in the current part.
    if *current_chars + raw_chars <= budget {
        current.push_str(block.raw);
        *current_chars += raw_chars;
        return Some(());
    }

    // Case 2: entire fenced block fits intact in a fresh part.
    if !current.is_empty() {
        let next_budget = part_budget(parts.len() + 2, max_chars, assumed_total)?;
        if raw_chars <= next_budget {
            flush(parts, current, current_chars);
            current.push_str(block.raw);
            *current_chars = raw_chars;
            return Some(());
        }
    }

    // Case 3: a single fenced block exceeds one part; close and reopen with the same fence/tag.
    let open_header = format!("{}{}", block.open_line, block.open_nl);
    let open_len = open_header.chars().count();
    let synthetic_close = "`".repeat(block.open_ticks);
    let inter_close = block.close_line.unwrap_or(&synthetic_close);
    let inter_close_len = inter_close.chars().count();
    let final_close = block.close_line.unwrap_or("");
    let final_close_len = final_close.chars().count();

    if !current.is_empty() {
        let avail = budget.saturating_sub(*current_chars);
        let next_budget = part_budget(parts.len() + 2, max_chars, assumed_total)?;
        let first_line_len = first_line_chars(block.body);
        let first_fits_here = avail >= open_len + inter_close_len + first_line_len;
        let first_fits_next = next_budget >= open_len + inter_close_len + first_line_len;
        if avail <= open_len + inter_close_len + 1 || (!first_fits_here && first_fits_next) {
            flush(parts, current, current_chars);
        }
    }

    let mut body_rem = block.body;
    loop {
        let budget = part_budget(parts.len() + 1, max_chars, assumed_total)?;
        let avail = budget.saturating_sub(*current_chars);
        let body_chars = body_rem.chars().count();
        let needs_final_nl =
            !final_close.is_empty() && !body_rem.is_empty() && !body_rem.ends_with('\n');
        let final_total = open_len + body_chars + usize::from(needs_final_nl) + final_close_len;
        if final_total <= avail {
            current.push_str(&open_header);
            current.push_str(body_rem);
            if needs_final_nl {
                current.push('\n');
            }
            current.push_str(final_close);
            *current_chars += final_total;
            return Some(());
        }

        let budget_with_nl = avail.saturating_sub(open_len + inter_close_len);
        let budget_no_nl = avail.saturating_sub(open_len + inter_close_len + 1);
        if budget_with_nl == 0 && budget_no_nl == 0 {
            if !current.is_empty() {
                flush(parts, current, current_chars);
                continue;
            }
            return None;
        }

        let cut_opt = if budget_with_nl > 0 {
            let limit = nth_char_byte(body_rem, budget_with_nl);
            let prefix = &body_rem[..limit];
            last_blank_line_end(prefix, true).or_else(|| last_delim_end(prefix, "\n", true))
        } else {
            None
        };

        let cut = if let Some(cut) = cut_opt {
            cut
        } else if budget_no_nl > 0 {
            let limit = nth_char_byte(body_rem, budget_no_nl);
            let prefix = &body_rem[..limit];
            last_delim_end(prefix, " ", false).unwrap_or(limit)
        } else if !current.is_empty() {
            flush(parts, current, current_chars);
            continue;
        } else {
            return None;
        };

        if cut == 0 {
            return None;
        }

        let chunk = &body_rem[..cut];
        current.push_str(&open_header);
        current.push_str(chunk);
        if !chunk.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(inter_close);
        flush(parts, current, current_chars);
        body_rem = &body_rem[cut..];
    }
}

fn split_segments(
    segments: &[Segment<'_>],
    max_chars: usize,
    assumed_total: usize,
) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;

    for &segment in segments {
        match segment {
            Segment::Plain(text) => split_plain(
                text,
                max_chars,
                assumed_total,
                &mut parts,
                &mut current,
                &mut current_chars,
            )?,
            Segment::Fence(block) => split_fence(
                block,
                max_chars,
                assumed_total,
                &mut parts,
                &mut current,
                &mut current_chars,
            )?,
        }
    }

    flush(&mut parts, &mut current, &mut current_chars);
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip_part_prefix(part: &str, expected_index: usize, expected_total: usize) -> &str {
        let prefix = format!("({expected_index}/{expected_total}) ");
        part.strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("expected prefix {prefix:?} on {part:?}"))
    }

    fn join_plain_parts(parts: &[String]) -> String {
        let total = parts.len();
        parts
            .iter()
            .enumerate()
            .map(|(i, p)| strip_part_prefix(p, i + 1, total))
            .collect()
    }

    fn join_fence_split_parts(parts: &[String], open_tag: &str, close_fence: &str) -> String {
        let total = parts.len();
        let opener = format!("{open_tag}\n");
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            let mut body = strip_part_prefix(part, i + 1, total);
            if i > 0 {
                body = body.strip_prefix(&opener).unwrap_or_else(|| {
                    panic!("part {} missing reopen {opener:?}: {body:?}", i + 1)
                });
            }
            if i + 1 < total {
                let close_with_nl = format!("\n{close_fence}");
                let without_close = body.strip_suffix(&close_with_nl).unwrap_or_else(|| {
                    panic!("part {} missing close {close_fence:?}: {body:?}", i + 1)
                });
                out.push_str(without_close);
                continue;
            }
            out.push_str(body);
        }
        out
    }

    #[test]
    fn split_prefers_paragraph_then_line_then_space() {
        // 1. Blank line wins over later single line break and spaces.
        let para_text = "alpha beta\n\ngamma delta\nepsilon zeta eta";
        let para_parts = split_message(para_text, 35);
        assert_eq!(para_parts.len(), 2, "{para_parts:?}");
        assert!(para_parts[0].ends_with("\n\n"), "{para_parts:?}");
        assert!(para_parts.iter().all(|p| p.chars().count() <= 35));
        assert_eq!(join_plain_parts(&para_parts), para_text);

        // 2. Single line break wins over later spaces when no blank line fits.
        let line_text = "alpha beta gamma\ndelta epsilon zeta eta";
        let line_parts = split_message(line_text, 32);
        assert_eq!(line_parts.len(), 2);
        assert!(line_parts[0].ends_with('\n'), "{line_parts:?}");
        assert!(!line_parts[0].ends_with("\n\n"), "{line_parts:?}");
        assert!(line_parts.iter().all(|p| p.chars().count() <= 32));
        assert_eq!(join_plain_parts(&line_parts), line_text);

        // 3. Space wins over mid-word cut when no newline fits.
        let space_text = "alpha beta gamma delta epsilon zeta";
        let space_parts = split_message(space_text, 24);
        assert!(space_parts.len() >= 2);
        assert!(space_parts[0].ends_with(' '), "{space_parts:?}");
        assert!(space_parts.iter().all(|p| p.chars().count() <= 24));
        assert_eq!(join_plain_parts(&space_parts), space_text);

        // 4. Hard split inside a word only when a single word exceeds the limit.
        let word_text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let word_parts = split_message(word_text, 18);
        assert_eq!(word_parts.len(), 3);
        assert!(word_parts.iter().all(|p| p.chars().count() <= 18));
        assert_eq!(join_plain_parts(&word_parts), word_text);
    }

    #[test]
    fn code_fence_is_kept_intact_across_parts() {
        // Case A: a code block that fits in one part is never split.
        let block = "```rust\nfn hello() {\n    println!(\"hi\");\n}\n```";
        let text = format!("Intro prose before code block.\n\n{block}\n\nOutro.");
        let limit = 60;
        let parts = split_message(&text, limit);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert!(parts.iter().all(|p| p.chars().count() <= limit));
        assert!(
            !parts[0].contains("```"),
            "fence leaked into part 1: {parts:?}"
        );
        assert!(
            parts[1].contains(block),
            "block split across parts: {parts:?}"
        );
        assert_eq!(join_plain_parts(&parts), text);

        // Case B: a code block longer than the limit is closed and reopened with the same tag.
        let mut long_code = String::from("```rust\n");
        for i in 0..12 {
            long_code.push_str(&format!("let value_{i:02} = {i};\n"));
        }
        long_code.push_str("```");
        let long_limit = 80;
        let long_parts = split_message(&long_code, long_limit);
        assert!(long_parts.len() >= 3, "{long_parts:?}");
        for (i, part) in long_parts.iter().enumerate() {
            assert!(
                part.chars().count() <= long_limit,
                "part {} too long ({}): {part:?}",
                i + 1,
                part.chars().count()
            );
            let body = strip_part_prefix(part, i + 1, long_parts.len());
            assert!(body.starts_with("```rust\n"), "missing reopen: {body:?}");
            assert!(body.ends_with("\n```"), "missing close: {body:?}");
        }
        // Rejoin line-split fence: keep the newline that preceded each synthetic closing fence.
        let mut rejoined = String::new();
        let total = long_parts.len();
        for (i, part) in long_parts.iter().enumerate() {
            let mut body = strip_part_prefix(part, i + 1, total);
            if i > 0 {
                body = body.strip_prefix("```rust\n").unwrap();
            }
            if i + 1 < total {
                body = body.strip_suffix("```").unwrap();
            }
            rejoined.push_str(body);
        }
        assert_eq!(rejoined, long_code);

        // Case C: a single long line inside a fenced code block still closes/reopens cleanly.
        let single_line = format!("```py\n{}\n```", "x".repeat(90));
        let sl_parts = split_message(&single_line, 50);
        assert!(sl_parts.len() >= 2, "{sl_parts:?}");
        for (i, part) in sl_parts.iter().enumerate() {
            assert!(part.chars().count() <= 50, "{part:?}");
            let body = strip_part_prefix(part, i + 1, sl_parts.len());
            assert!(body.starts_with("```py\n"), "{body:?}");
            assert!(body.ends_with("\n```"), "{body:?}");
        }
        assert_eq!(
            join_fence_split_parts(&sl_parts, "```py", "```"),
            single_line
        );
    }

    #[test]
    fn split_counts_unicode_characters() {
        // Exactly at the limit in chars (even though UTF-8 byte length is much larger) -> 1 part.
        let exact = "é".repeat(50);
        assert!(exact.len() > 50);
        assert_eq!(split_message(&exact, 50), vec![exact.clone()]);

        // One char over the limit -> 2 numbered parts, counted by chars not bytes.
        let over = "日本語😀é".repeat(12); // 60 chars, > 150 bytes
        assert_eq!(over.chars().count(), 60);
        assert!(over.len() > 150);
        let parts = split_message(&over, 40);
        assert_eq!(parts.len(), 2, "{parts:?}");
        for part in &parts {
            assert!(part.chars().count() <= 40, "{part:?}");
        }
        assert_eq!(join_plain_parts(&parts), over);
    }

    #[test]
    fn handles_empty_exact_and_ten_plus_parts() {
        assert_eq!(split_message("", 100), vec![""]);
        let exact = "a".repeat(20);
        assert_eq!(split_message(&exact, 20), vec![exact]);

        // 10+ parts: prefix width grows from "(1/9) " (6 chars) to "(10/10) " (8 chars).
        let many = "word ".repeat(60); // 300 chars
        let parts = split_message(&many, 32);
        assert!(
            parts.len() >= 10,
            "expected >= 10 parts, got {}",
            parts.len()
        );
        let total = parts.len();
        for (i, part) in parts.iter().enumerate() {
            assert!(
                part.chars().count() <= 32,
                "part {}/{} exceeds 32 chars ({}): {part:?}",
                i + 1,
                total,
                part.chars().count()
            );
            assert!(part.starts_with(&format!("({}/{total}) ", i + 1)));
        }
        assert_eq!(join_plain_parts(&parts), many);
    }
}
