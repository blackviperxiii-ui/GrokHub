//! Clean chat surface. The model still sees HOST_RESULT; the user sees thought and the answer.
//! Host, hands, and connector work stay off the pane until the final reply.

use crate::attach::TEXT_FILE_CAP;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    User,
    Assistant,
    Thought,
    Tool,
    /// A slash or system result the cabin wrote (`/sync`, `/privacy`, `/help`, ...).
    /// It keeps one style as it ages and never folds into a thought (GL-05).
    Result,
}

/// Who wrote a transcript message. The cabin tags its own results with
/// `mark_slash_result` when it writes them, so the pane sorts by that origin
/// and never by what the text says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageOrigin {
    Person,
    Model,
    Cabin,
}

pub fn message_origin(role: &str, content: &str) -> MessageOrigin {
    match role {
        "user" => MessageOrigin::Person,
        "assistant" if content.starts_with(crate::slash::SLASH_RESULT_PREFIX) => {
            MessageOrigin::Cabin
        }
        _ => MessageOrigin::Model,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatView {
    pub kind: ChatKind,
    pub title: String,
    pub body: String,
}

pub const CHAT_BLOCK_GAP: f32 = 10.0;
pub const THOUGHT_CLUSTER_GAP: f32 = 3.0;

/// Consecutive thoughts sit in one cluster; other blocks keep the chat gap.
pub fn cluster_gap(this_thought: bool, next_thought: bool) -> f32 {
    if this_thought && next_thought {
        THOUGHT_CLUSTER_GAP
    } else {
        CHAT_BLOCK_GAP
    }
}

pub fn thought_shows_label(prev_thought: bool) -> bool {
    !prev_thought
}

pub fn thought_shows_acts(next_thought: bool) -> bool {
    !next_thought
}

/// How one agent thought is drawn. A new thought starts expanded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThoughtFold {
    /// Full thought. This is the cabin default.
    #[default]
    Expanded,
    /// One short row that can be opened again.
    Minimized,
    /// That thought is not drawn. The reply stays.
    Hidden,
}

/// A control on one thought. Hide and minimize never apply to the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThoughtFoldAct {
    Expand,
    Minimize,
    Hide,
}

/// Label on the minimized row.
pub const THOUGHT_ROW_LABEL: &str = "Thought";

impl ThoughtFold {
    pub fn apply(self, act: ThoughtFoldAct) -> Self {
        match act {
            ThoughtFoldAct::Expand => Self::Expanded,
            ThoughtFoldAct::Minimize => Self::Minimized,
            ThoughtFoldAct::Hide => Self::Hidden,
        }
    }

    /// The full thought text. Minimized and hidden do not paint it.
    pub fn paints_body(self) -> bool {
        matches!(self, Self::Expanded)
    }

    /// Minimized keeps one short row. Hidden draws nothing.
    pub fn paints_row(self) -> bool {
        matches!(self, Self::Expanded | Self::Minimized)
    }
}

/// One collapse control. Expanded collapses the body; minimized expands it.
/// Hide is not offered. A fold already stored as hidden still draws nothing.
pub fn thought_fold_controls(fold: ThoughtFold) -> &'static [&'static str] {
    match fold {
        ThoughtFold::Expanded => &["Collapse"],
        ThoughtFold::Minimized => &["Expand"],
        ThoughtFold::Hidden => &[],
    }
}

pub fn thought_control_act(label: &str) -> Option<ThoughtFoldAct> {
    match label {
        "Expand" => Some(ThoughtFoldAct::Expand),
        "Collapse" | "Minimize" => Some(ThoughtFoldAct::Minimize),
        "Hide" => Some(ThoughtFoldAct::Hide),
        _ => None,
    }
}

/// Thoughts start collapsed when Settings Always collapse is on, or this
/// session already folded its thoughts. Always off keeps each thread separate.
pub fn session_thoughts_start_collapsed(always_collapse: bool, session_collapsed: bool) -> bool {
    always_collapse || session_collapsed
}

/// No stored fold follows the session default. A stored fold is an explicit
/// choice: Expanded is one thought opened by hand; Minimized is a session fold.
pub fn effective_thought_fold(stored: Option<ThoughtFold>, start_collapsed: bool) -> ThoughtFold {
    stored.unwrap_or(if start_collapsed {
        ThoughtFold::Minimized
    } else {
        ThoughtFold::Expanded
    })
}

/// A click that actually changed the fold. The same state is not an action.
pub fn thought_fold_transition(before: ThoughtFold, after: ThoughtFold) -> Option<ThoughtFoldAct> {
    if before == after {
        None
    } else {
        match after {
            ThoughtFold::Expanded => Some(ThoughtFoldAct::Expand),
            ThoughtFold::Minimized => Some(ThoughtFoldAct::Minimize),
            ThoughtFold::Hidden => Some(ThoughtFoldAct::Hide),
        }
    }
}

/// Collapse marks the session and folds every thought in it.
/// Expand opens only `index` and leaves the session flag set so siblings stay folded.
/// Returns true when the act folded the whole session.
pub fn apply_session_thought_act(
    folds: &mut [ThoughtFold],
    session_collapsed: &mut bool,
    index: usize,
    act: ThoughtFoldAct,
) -> bool {
    match act {
        ThoughtFoldAct::Minimize => {
            *session_collapsed = true;
            for fold in folds.iter_mut() {
                *fold = ThoughtFold::Minimized;
            }
            true
        }
        ThoughtFoldAct::Expand => {
            if let Some(fold) = folds.get_mut(index) {
                *fold = ThoughtFold::Expanded;
            }
            false
        }
        ThoughtFoldAct::Hide => {
            if let Some(fold) = folds.get_mut(index) {
                *fold = ThoughtFold::Hidden;
            }
            false
        }
    }
}

/// Folding a thought never drops the reply, a user turn, or a tool row.
pub fn thought_fold_draws(kind: ChatKind, fold: ThoughtFold) -> bool {
    match kind {
        ChatKind::Thought => fold.paints_row(),
        ChatKind::User | ChatKind::Assistant | ChatKind::Tool | ChatKind::Result => true,
    }
}

/// Identity of a thought's text after the same scrub the transcript uses.
/// A live block and the stored view of that thought share this key, so Hide
/// and Minimize survive the handoff. A different body is a new thought.
pub fn thought_body_key(body: &str) -> u64 {
    let norm = scrub_thought(body);
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// How far above the newest message still counts as reading the tail.
pub const CHAT_TAIL_SLACK: f32 = 48.0;

/// Frames the pane keeps pulling itself to the newest message after a chat opens.
/// One is not enough: the first frame lays the transcript out, and the real height
/// only exists once that pass is done.
pub const CHAT_TAIL_FRAMES: u8 = 3;

/// True when the reader has scrolled up and away from the newest message. A pane
/// shorter than its content is already showing everything.
pub fn scrolled_off_tail(offset_y: f32, content_h: f32, view_h: f32, slack: f32) -> bool {
    let max = content_h - view_h;
    if max <= slack {
        return false;
    }
    offset_y < max - slack
}

pub fn visible_turn_count(messages: &[(String, String)]) -> usize {
    visible_turn_count_from(messages.iter().map(|(r, c)| (r.as_str(), c.as_str())))
}

/// Same count without cloning an 8MB transcript onto the UI thread.
pub fn visible_turn_count_from<'a, I>(messages: I) -> usize
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    messages
        .into_iter()
        .filter(|(role, content)| *role == "user" && !is_workload_user(content))
        .count()
}

/// Marker written after the cabin saves `SKILL.md`. The pane shows the note.
pub const SKILL_SAVED_MARK: &str = "SKILL_SAVED";
pub const SKILL_SAVED_NOTE: &str = "Saved as skill";

pub fn is_skill_saved_mark(content: &str) -> bool {
    content.trim() == SKILL_SAVED_MARK
}

pub fn is_workload_user(content: &str) -> bool {
    let t = content.trim_start();
    t.starts_with("HOST_RESULT")
        || t.starts_with("HOST_DIFF")
        || t.starts_with("CONNECTOR_RESULT")
        || t.starts_with("COMPUTER_RESULT")
        || t.starts_with("FOLLOWUP:")
        || t.starts_with("[Goal step ")
        || t.starts_with("VERIFY_RESULT:")
        || crate::harness_view::is_harness_steering_text(t)
        || is_skill_saved_mark(t)
}

/// True when this turn already wrote `SKILL.md`.
pub fn stretch_saved_skill<'a, I>(messages: I) -> bool
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let msgs: Vec<(&str, &str)> = messages.into_iter().collect();
    let start = msgs
        .iter()
        .rposition(|(role, content)| *role == "user" && !is_workload_user(content))
        .map(|i| i + 1)
        .unwrap_or(0);
    msgs[start..]
        .iter()
        .any(|(role, content)| *role == "user" && is_skill_saved_mark(content))
}

pub fn merge_thinking(thought: &str, content: &str) -> String {
    merge_thinking_capped(thought, content, usize::MAX)
}

/// Same as [`merge_thinking`], but never allocates past `cap` (UTF-8 safe).
pub fn merge_thinking_capped(thought: &str, content: &str, cap: usize) -> String {
    let thought = thought.trim();
    let mut out = String::new();
    if thought.is_empty() {
        push_capped(&mut out, content, cap);
        return out;
    }
    // The first blank line ends the thought, so a multi-paragraph thought
    // must not carry one or its later paragraphs land in the reply bubble.
    let thought = one_paragraph(thought);
    push_capped(&mut out, "THINKING:\n", cap);
    push_capped(&mut out, &thought, cap);
    push_capped(&mut out, "\n\n", cap);
    push_capped(&mut out, content, cap);
    out
}

fn one_paragraph(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn push_capped(buf: &mut String, part: &str, cap: usize) {
    if buf.len() >= cap {
        return;
    }
    let room = cap.saturating_sub(buf.len());
    if part.len() <= room {
        buf.push_str(part);
        return;
    }
    let mut end = room;
    while end > 0 && !part.is_char_boundary(end) {
        end -= 1;
    }
    buf.push_str(&part[..end]);
}

pub fn strip_thinking(content: &str) -> String {
    let content = crate::turn_timeline::strip_turn_labels(content);
    let (thought, rest) = split_thought(&content);
    if thought.is_empty() {
        rest.trim().to_string()
    } else {
        strip_thinking(&rest)
    }
}

pub fn visible_chat(messages: &[(String, String)]) -> Vec<ChatView> {
    visible_chat_refs(
        messages
            .iter()
            .map(|(role, content)| (role.as_str(), content.as_str())),
    )
}

pub fn visible_chat_refs<'a>(
    messages: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<ChatView> {
    chat_views(messages, TEXT_FILE_CAP)
}

/// [`visible_chat_refs`] with every message whole, for a saved copy.
pub(crate) fn whole_chat_refs<'a>(
    messages: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<ChatView> {
    chat_views(messages, usize::MAX)
}

fn chat_views<'a>(
    messages: impl IntoIterator<Item = (&'a str, &'a str)>,
    cap: usize,
) -> Vec<ChatView> {
    let mut out = Vec::new();
    let mut stretch: Vec<(&str, &str)> = Vec::new();
    let mut ask = "";
    for (role, content) in messages {
        if role == "user" && !is_workload_user(content) {
            emit_stretch(&mut out, &stretch, ask, cap);
            stretch.clear();
            ask = content;
            out.push(ChatView {
                kind: ChatKind::User,
                title: String::new(),
                body: view_text(content, cap).to_string(),
            });
        } else {
            stretch.push((role, content));
        }
    }
    emit_stretch(&mut out, &stretch, ask, cap);
    out
}

/// Display prefix. Transcript messages may hold `IMAGE_FILE_CAP`; views must not.
fn view_text(s: &str, cap: usize) -> &str {
    if s.len() <= cap {
        return s;
    }
    let mut end = cap;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Rebuild only the trailing stretch after the last real user turn.
/// Stream deltas must not clone earlier messages into a new view list.
/// Returns how many leading views were kept, so per-view caches can keep theirs.
pub fn refresh_last_stretch(views: &mut Vec<ChatView>, messages: &[(&str, &str)]) -> usize {
    let Some(user_i) = messages
        .iter()
        .rposition(|(role, content)| *role == "user" && !is_workload_user(content))
    else {
        *views = visible_chat_refs(messages.iter().copied());
        return 0;
    };
    let Some(view_i) = views.iter().rposition(|v| v.kind == ChatKind::User) else {
        *views = visible_chat_refs(messages.iter().copied());
        return 0;
    };
    let ask = messages[user_i].1;
    views.truncate(view_i + 1);
    emit_stretch(views, &messages[user_i + 1..], ask, TEXT_FILE_CAP);
    view_i + 1
}

fn hop_is_work(rest: &str) -> bool {
    crate::turn_timeline::hop_is_work(rest)
}

/// The last reply in a timeline is a work hop, so it is not the answer and a
/// pending reply stays pending until the stretch ends or a real reply lands.
fn timeline_ends_on_work(parts: &[crate::turn_timeline::TurnPart]) -> bool {
    for part in parts.iter().rev() {
        if let crate::turn_timeline::TurnPart::Say(body) = part {
            return hop_is_work(view_text(body, TEXT_FILE_CAP));
        }
    }
    false
}

fn push_thought(out: &mut Vec<ChatView>, body: String) {
    if body.is_empty() {
        return;
    }
    out.push(ChatView {
        kind: ChatKind::Thought,
        title: "Thought".into(),
        body,
    });
}

fn emit_stretch(out: &mut Vec<ChatView>, stretch: &[(&str, &str)], ask: &str, cap: usize) {
    let ask = view_text(ask, TEXT_FILE_CAP);
    let teach = crate::recipe::user_asks_gui_help(ask) && !crate::recipe::user_asks_guide_only(ask);
    let mut last_final: Option<String> = None;
    let mut last_was_work = false;
    let mut saved_skill = false;
    for &(role, content) in stretch {
        if role == "user" && is_skill_saved_mark(content) {
            saved_skill = true;
            continue;
        }
        // A cabin result is not part of the model's reply. The model's run so
        // far settles as if the stretch ended here, so the result never ages a
        // reply into a thought, and the result itself is never a thought.
        if message_origin(role, content) == MessageOrigin::Cabin {
            settle_reply(out, &mut last_final, last_was_work);
            last_was_work = false;
            let body = visible_assistant(view_text(content, cap));
            if !body.is_empty() {
                out.push(ChatView {
                    kind: ChatKind::Result,
                    title: String::new(),
                    body,
                });
            }
            continue;
        }
        // A timeline caps each part, not the whole turn, so a long run of
        // thoughts and tools cannot cut off the reply at its end.
        if role == "assistant" {
            if let Some(parts) = crate::turn_timeline::decode_turn(content) {
                if timeline_ends_on_work(&parts) {
                    last_was_work = true;
                } else {
                    if let Some(prev) = last_final.take() {
                        push_thought(out, prev);
                    }
                    last_was_work = false;
                }
                emit_turn(out, parts, cap);
                continue;
            }
        }
        let content = view_text(content, cap);
        if role == "user" && teach {
            if let Some(label) = crate::recipe::hands_step_label(content) {
                out.push(ChatView {
                    kind: ChatKind::Tool,
                    title: "Hands".into(),
                    body: label,
                });
            }
            continue;
        }
        if role != "assistant" {
            continue;
        }
        let (thought, rest) = split_thought(content);
        if !thought.is_empty() {
            let thought = scrub_thought(&thought);
            if !thought.is_empty() {
                push_thought(out, thought);
            }
        }
        let prose = visible_assistant(&rest);
        if hop_is_work(&rest) {
            if !prose.is_empty() {
                push_thought(out, prose);
            }
            last_was_work = true;
        } else {
            last_was_work = false;
            if !prose.is_empty() {
                if let Some(prev) = last_final.take() {
                    push_thought(out, prev);
                }
                last_final = Some(prose);
            }
        }
    }
    settle_reply(out, &mut last_final, last_was_work);
    if saved_skill {
        out.push(ChatView {
            kind: ChatKind::Assistant,
            title: String::new(),
            body: SKILL_SAVED_NOTE.into(),
        });
    }
}

/// End of a model run: the last prose is the reply, unless a work hop came
/// after it, in which case it was progress and folds into a thought.
fn settle_reply(out: &mut Vec<ChatView>, last_final: &mut Option<String>, last_was_work: bool) {
    let Some(prose) = last_final.take() else {
        return;
    };
    if last_was_work {
        push_thought(out, prose);
    } else {
        out.push(ChatView {
            kind: ChatKind::Assistant,
            title: String::new(),
            body: prose,
        });
    }
}

/// A timeline turn paints the way it streamed: each thought, each run of
/// tools as one row, and each reply as its own bubble.
fn emit_turn(out: &mut Vec<ChatView>, parts: Vec<crate::turn_timeline::TurnPart>, cap: usize) {
    use crate::turn_timeline::{encode_tool_rows, tool_group_label, TurnPart};
    let mut tools = Vec::new();
    let flush = |out: &mut Vec<ChatView>, tools: &mut Vec<crate::turn_timeline::ToolRow>| {
        if tools.is_empty() {
            return;
        }
        out.push(ChatView {
            kind: ChatKind::Tool,
            title: tool_group_label(
                tools
                    .iter()
                    .map(|r| (r.title.as_str(), r.status.as_str(), r.detail.as_str())),
            ),
            body: encode_tool_rows(tools),
        });
        tools.clear();
    };
    for part in parts {
        match part {
            TurnPart::Tool(row) => tools.push(row),
            TurnPart::Thought(body) => {
                let thought = scrub_thought(view_text(&body, cap));
                if !thought.is_empty() {
                    flush(out, &mut tools);
                    push_thought(out, thought);
                }
            }
            TurnPart::Say(body) => {
                let raw = view_text(&body, cap);
                let prose = visible_assistant(raw);
                if !prose.is_empty() {
                    flush(out, &mut tools);
                    if hop_is_work(raw) {
                        push_thought(out, prose);
                    } else {
                        out.push(ChatView {
                            kind: ChatKind::Assistant,
                            title: String::new(),
                            body: prose,
                        });
                    }
                }
            }
        }
    }
    flush(out, &mut tools);
}

pub(crate) fn is_protocol_line(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("HOST_CMD")
        || t.starts_with("COMPUTER_CMD")
        || t.starts_with("CONNECTOR_CMD")
        || t.starts_with("WORK_PIN:")
        || t.starts_with("WORK_UPDATE:")
        || t.starts_with("VERIFY_OK")
        || t.starts_with("GOAL_COMPLETE")
        || t.starts_with("GOAL_BLOCKED")
        || t.starts_with("CONSULT:")
        || t.starts_with("IMAGINE_PROMPT:")
        || t.starts_with("USER_FACT:")
        || t.starts_with("BACKGROUND_TASK:")
        || crate::objectives::is_marker_line(t)
}

/// User-visible assistant prose. Thinking, protocol, replayed transcripts, and tool dumps do not count.
pub fn assistant_prose(text: &str) -> String {
    shape_assistant_reply(&visible_assistant(&strip_thinking(text)))
}

/// The new answer only. A replay of the chat, or a fenced tool dump, stays off the bubble.
fn shape_assistant_reply(text: &str) -> String {
    let text = newest_reply(text);
    let (text, dropped) = without_gibberish_fences(&text);
    let text = text.trim().to_string();
    if text.is_empty() && dropped {
        "Done. I kept the code and logs off this chat.".into()
    } else {
        text
    }
}

fn is_role_header(line: &str) -> bool {
    let t = line.trim().trim_end_matches(':').trim();
    let t = t.trim_start_matches('#').trim();
    matches!(
        t.to_ascii_lowercase().as_str(),
        "user" | "human" | "assistant" | "grok"
    ) && (line.trim().ends_with(':') || line.trim().starts_with('#'))
}

fn newest_reply(text: &str) -> String {
    let mut last_assistant: Option<usize> = None;
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let t = line
            .trim()
            .trim_start_matches('#')
            .trim()
            .to_ascii_lowercase();
        let role = t.trim_end_matches(':').trim();
        if is_role_header(line) && (role == "assistant" || role == "grok") {
            last_assistant = Some(i);
        }
    }
    if let Some(i) = last_assistant {
        return lines[i + 1..].join("\n");
    }
    text.to_string()
}

fn without_gibberish_fences(text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut lang = String::new();
    let mut body = String::new();
    let mut in_fence = false;
    let mut dropped = false;
    for line in text.lines() {
        let t = line.trim();
        if !in_fence && t.starts_with("```") {
            in_fence = true;
            lang = t.trim_start_matches('`').trim().to_ascii_lowercase();
            body.clear();
            continue;
        }
        if in_fence && t.starts_with("```") {
            in_fence = false;
            if gibberish_fence(&lang, &body) {
                dropped = true;
            } else {
                out.push_str("```");
                if !lang.is_empty() {
                    out.push_str(&lang);
                }
                out.push('\n');
                out.push_str(&body);
                if !body.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("```\n");
            }
            lang.clear();
            body.clear();
            continue;
        }
        if in_fence {
            body.push_str(line);
            body.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if in_fence && gibberish_fence(&lang, &body) {
        dropped = true;
    } else if in_fence {
        out.push_str(&body);
    }
    (out, dropped)
}

fn gibberish_fence(lang: &str, body: &str) -> bool {
    let lang = lang.trim();
    if matches!(lang, "json" | "diff" | "patch" | "log" | "toml") {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    if lower.contains("\"tool_call\"")
        || lower.contains("tool_use")
        || lower.contains("host_cmd")
        || lower.contains("host_result")
    {
        return true;
    }
    body.lines().count() > 24
        && (lower.contains("\nfn ") || lower.contains("pub struct ") || lower.contains("\nimport "))
}

fn visible_assistant(text: &str) -> String {
    let text = crate::turn_timeline::strip_turn_labels(text);
    let text = text
        .strip_prefix("SLASH_RESULT:\n")
        .or_else(|| text.strip_prefix("SLASH_RESULT:"))
        .unwrap_or(&text);
    // Model-only untrusted fences (web_search / web_fetch / …) must never paint
    // in the user-facing bubble — drop open→close blocks and stray markers.
    let text = strip_untrusted_fences(text);
    // LO-51: a tool call the model wrote as text is not for the user.
    let text = crate::tool_tags::strip_tool_tags(&text);
    let mut lines: Vec<&str> = Vec::new();
    let mut skip_until: Option<String> = None;
    for line in text.lines() {
        if let Some(end) = skip_until.as_deref() {
            if line.trim() == end {
                skip_until = None;
            }
            continue;
        }
        if is_protocol_line(line) {
            skip_until = host_cmd_heredoc_delim(line);
            continue;
        }
        lines.push(line);
    }
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n").trim().to_string()
}

/// Drop `<<<UNTRUSTED …>>>` / `<<<END_UNTRUSTED …>>>` fence blocks from text
/// shown to the user. Tool results stay fenced for the model only.
fn strip_untrusted_fences(text: &str) -> String {
    const OPEN: &str = "<<<UNTRUSTED";
    const CLOSE: &str = "<<<END_UNTRUSTED";
    if !text.contains(OPEN) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_at) = rest.find(OPEN) {
        out.push_str(&rest[..open_at]);
        let after_open = &rest[open_at..];
        let Some(close_at) = after_open.find(CLOSE) else {
            // Unclosed fence: drop from the open marker to the end.
            return out;
        };
        let after_close = &after_open[close_at..];
        let Some(end) = after_close.find(">>>") else {
            return out;
        };
        rest = &after_close[end + 3..];
        if rest.starts_with('\n') {
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// `HOST_CMD: cat <<'EOF'` hides the script until `EOF`.
pub(crate) fn host_cmd_heredoc_delim(line: &str) -> Option<String> {
    let t = line.trim();
    let idx = t.find("<<")?;
    let rest = t[idx + 2..].trim_start();
    let rest = rest.strip_prefix('-').unwrap_or(rest).trim_start();
    let rest = rest
        .trim_start_matches('\'')
        .trim_start_matches('"')
        .trim_start_matches('\'');
    let delim: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if delim.is_empty() {
        None
    } else {
        Some(delim)
    }
}

/// Eight or more consecutive words copied from the turn's prompt rules.
const ECHO_RUN: usize = 8;

/// Prompt text a reply or a thought must not repeat, including the chip rule
/// that used to say to end every reply with a hidden block.
const ECHO_SEEDS: &[&str] = &[
    "End every reply with a hidden block the app turns into tap buttons",
    "Notes from earlier turns are old. Follow only these, for this message.",
];

/// Word lists the echo strip matches against.
pub struct PromptEcho {
    sources: Vec<Vec<String>>,
    grams: std::collections::HashMap<String, Vec<(u16, u16)>>,
}

fn echo_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '\'' || ch == '\u{2019}' {
            word.push(ch.to_ascii_lowercase());
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn echo_index(sources: Vec<Vec<String>>) -> PromptEcho {
    let mut grams = std::collections::HashMap::new();
    for (si, src) in sources.iter().enumerate() {
        if src.len() < ECHO_RUN {
            continue;
        }
        for off in 0..=src.len() - ECHO_RUN {
            let key = src[off..off + ECHO_RUN].join(" ");
            grams
                .entry(key)
                .or_insert_with(Vec::new)
                .push((si as u16, off as u16));
        }
    }
    PromptEcho { sources, grams }
}

fn known_echo() -> &'static PromptEcho {
    use std::sync::OnceLock;
    static CELL: OnceLock<PromptEcho> = OnceLock::new();
    CELL.get_or_init(|| {
        let mut raw = vec![
            crate::chip_trailer::CHIP_TRAILER_RULE.to_string(),
            crate::conversation::CORE.to_string(),
            include_str!("../assets/playbooks/chat-hangout.toml").to_string(),
        ];
        raw.extend(ECHO_SEEDS.iter().map(|s| (*s).to_string()));
        raw.push(crate::personality::nyx().tone_rules);
        echo_index(
            raw.into_iter()
                .map(|text| echo_words(&text))
                .filter(|words| words.len() >= ECHO_RUN)
                .collect(),
        )
    })
}

/// Rules for this turn, plus the standing prompt text, as word runs.
pub fn prompt_echo_index(extra: &[&str]) -> PromptEcho {
    if extra.is_empty() {
        return PromptEcho {
            sources: known_echo().sources.clone(),
            grams: known_echo().grams.clone(),
        };
    }
    let mut sources = known_echo().sources.clone();
    for text in extra {
        let words = echo_words(text);
        if words.len() >= ECHO_RUN {
            sources.push(words);
        }
    }
    echo_index(sources)
}

/// Drop any run of 8 or more consecutive words copied from `index`.
/// Text with nothing copied is returned unchanged.
pub fn strip_prompt_echo(text: &str, index: &PromptEcho) -> String {
    let spans = echo_spans(text);
    if spans.len() < ECHO_RUN {
        return text.to_string();
    }
    let mut drop = vec![false; spans.len()];
    let words: Vec<&str> = spans.iter().map(|span| span.2.as_str()).collect();
    for i in 0..=words.len() - ECHO_RUN {
        let key = words[i..i + ECHO_RUN].join(" ");
        let Some(hits) = index.grams.get(&key) else {
            continue;
        };
        for &(si, off) in hits {
            let src = &index.sources[si as usize];
            let mut n = ECHO_RUN;
            let mut at = off as usize + ECHO_RUN;
            while i + n < words.len() && at < src.len() && words[i + n] == src[at] {
                n += 1;
                at += 1;
            }
            for flag in &mut drop[i..i + n] {
                *flag = true;
            }
        }
    }
    if drop.iter().all(|flag| !flag) {
        return text.to_string();
    }
    if drop.iter().all(|flag| *flag) {
        return String::new();
    }
    let mut bytes = text.as_bytes().to_vec();
    for (i, span) in spans.iter().enumerate() {
        if drop[i] {
            for byte in &mut bytes[span.0..span.1] {
                *byte = b' ';
            }
            // The period that closed the echoed sentence is not a word.
            if span.1 < bytes.len() && matches!(bytes[span.1], b'.' | b'!' | b'?' | b',') {
                bytes[span.1] = b' ';
            }
        }
    }
    String::from_utf8_lossy(&bytes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Same strip against the standing rules (chip rule, core, hangout playbook, tones).
pub fn strip_known_prompt_echo(text: &str) -> String {
    strip_prompt_echo(text, known_echo())
}

fn is_paraphrase_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "the"
            | "and"
            | "for"
            | "are"
            | "but"
            | "not"
            | "you"
            | "all"
            | "can"
            | "had"
            | "her"
            | "was"
            | "one"
            | "our"
            | "out"
            | "day"
            | "get"
            | "has"
            | "him"
            | "his"
            | "how"
            | "its"
            | "let"
            | "may"
            | "new"
            | "now"
            | "old"
            | "see"
            | "two"
            | "way"
            | "who"
            | "did"
            | "she"
            | "use"
            | "with"
            | "that"
            | "this"
            | "from"
            | "have"
            | "they"
            | "been"
            | "were"
            | "what"
            | "when"
            | "your"
            | "will"
            | "each"
            | "into"
            | "more"
            | "only"
            | "over"
            | "some"
            | "such"
            | "than"
            | "them"
            | "then"
            | "also"
            | "back"
            | "just"
            | "like"
            | "make"
            | "many"
            | "much"
            | "must"
            | "need"
            | "none"
            | "said"
            | "same"
            | "tell"
            | "does"
            | "want"
            | "well"
            | "here"
            | "there"
            | "their"
            | "about"
            | "after"
            | "again"
            | "being"
            | "could"
            | "every"
            | "first"
            | "found"
            | "going"
            | "great"
            | "might"
            | "never"
            | "other"
            | "right"
            | "shall"
            | "still"
            | "think"
            | "those"
            | "under"
            | "using"
            | "where"
            | "which"
            | "while"
            | "would"
            | "you're"
            | "you've"
            | "don't"
            | "didn't"
            | "doesn't"
            | "won't"
            | "can't"
            | "isn't"
            | "aren't"
            | "wasn't"
            | "weren't"
            | "i'm"
            | "i've"
            | "i'll"
            | "it's"
            | "that's"
    )
}

fn content_words(text: &str) -> std::collections::BTreeSet<String> {
    let normalized = text.replace(['\u{2019}', '\u{2018}'], "'").to_lowercase();
    normalized
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
        .filter_map(|raw| {
            let trimmed = raw.trim_matches('\'');
            let tok = trimmed.strip_suffix("'s").unwrap_or(trimmed);
            let keep_len =
                tok.len() >= 3 || (tok.len() >= 2 && tok.chars().any(|c| c.is_ascii_digit()));
            (keep_len && !is_paraphrase_stopword(tok)).then(|| tok.to_string())
        })
        .collect()
}

/// True when the user asks to hear back what is saved or known about them,
/// so an answer drawn from background context is the expected reply.
fn asks_to_recall_context(user_lower: &str) -> bool {
    let toks: Vec<&str> = user_lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|t| t.trim_matches('\''))
        .filter(|t| !t.is_empty())
        .collect();
    let text = format!(" {} ", toks.join(" "));
    let has = |phrases: &[&str]| phrases.iter().any(|p| text.contains(&format!(" {p} ")));

    const RECALL_PHRASES: &[&str] = &[
        "remind me of",
        "remind me what",
        "remind me about",
        "remind me which",
        "remind me who",
        "remind me where",
        "remind me how",
        "refresh my memory",
        "recall my",
        "recall what",
        "recall the",
        "can you recall",
        "could you recall",
        "please recall",
        "recap my",
        "recap what",
        "do you remember",
        "can you remember",
        "anything you remember",
        "everything you remember",
        "what you remember",
        "know about me",
        "remember about me",
        "learned about me",
        "learnt about me",
        "saved about me",
        "stored about me",
        "do you have on me",
        "have you learned",
        "have you learnt",
        "you've learned",
        "you have learned",
        "you learned about",
        "have you saved",
        "have you stored",
        "have you remembered",
        "did you save",
        "did you store",
        "you've saved",
        "you've stored",
        "you have saved",
        "you have stored",
        "what you saved",
        "what you stored",
        "that you saved",
        "you saved about",
        "did i tell you",
        "have i told you",
        "i've told you",
        "what do i prefer",
        "what do i like",
        "who am i",
    ];
    if toks.first() == Some(&"recall") || has(RECALL_PHRASES) {
        return true;
    }

    const SAVED_THINGS: &[&str] = &[
        "preference",
        "preferences",
        "prefs",
        "memory",
        "memories",
        "settings",
        "saved info",
        "saved information",
        "saved notes",
        "saved details",
        "saved facts",
        "stored info",
        "stored information",
        "stored notes",
        "stored details",
        "my profile",
        "my notes",
        "my info",
        "my information",
        "my details",
        "my interests",
        "my habits",
        "my setup",
        "my environment",
        "my instructions",
        "your instructions",
        "standing rules",
        "system prompt",
    ];
    if !has(SAVED_THINGS) {
        return false;
    }
    const CHANGES: &[&str] = &[
        "change", "update", "save", "store", "remember", "forget", "delete", "remove", "clear",
        "reset", "set", "add", "edit", "modify", "erase", "wipe", "generate", "create", "make",
        "build", "design", "write", "fix",
    ];
    if toks.iter().any(|t| CHANGES.contains(t)) {
        return false;
    }
    const ASKS: &[&str] = &[
        "what",
        "what's",
        "whats",
        "which",
        "list",
        "show",
        "tell",
        "summarize",
        "summarise",
        "summary",
        "describe",
        "read",
        "repeat",
        "review",
        "check",
        "give",
        "share",
        "explain",
        "remind",
        "display",
        "see",
        "know",
        "everything",
        "anything",
    ];
    toks.iter().any(|t| ASKS.contains(t)) || user_lower.trim_end().ends_with('?')
}

/// True when `reply` paraphrases the turn's system/environment/learned context
/// instead of answering the user's latest message.
pub fn is_prompt_paraphrase(reply: &str, user_text: &str, context_blocks: &[&str]) -> bool {
    let (visible, _) = crate::chip_trailer::split_chip_trailer(reply);
    let reply = visible.as_str();
    if reply.trim().is_empty() || user_text.trim().is_empty() {
        return false;
    }
    let user_cw = content_words(user_text);
    let reply_cw = content_words(reply);
    if reply_cw.is_empty() {
        return false;
    }
    let user_hits = reply_cw.intersection(&user_cw).count();
    let low_user_overlap =
        user_hits <= 1 || (user_cw.len() >= 4 && user_hits * 4 < user_cw.len());

    // Condition A: explicit environment/context-recitation framing or leaked
    // internal machinery tokens not present in the user's message.
    let reply_lower = reply.replace(['\u{2019}', '\u{2018}'], "'").to_lowercase();
    let user_lower = user_text
        .replace(['\u{2019}', '\u{2018}'], "'")
        .to_lowercase();

    const ECHO_PHRASES: &[&str] = &[
        "i see what you've laid out regarding",
        "i see what you have laid out regarding",
        "what you've laid out regarding your environment",
        "what you have laid out regarding your environment",
        "regarding your environment",
        "thanks for laying out your environment",
        "thanks for sharing your environment",
        "thank you for sharing your environment",
        "i've reviewed your environment",
        "i have reviewed your environment",
        "based on your environment notes",
        "from your environment notes",
        "according to your system prompt",
        "from the cabin note",
        "per your standing rules",
        "noted your environment and preferences",
        "i have noted your environment",
    ];
    const INTERNAL_TOKENS: &[&str] = &[
        "host_cmd",
        "host_result",
        "cabin-volatile",
        "learned-context",
        "memory-context",
        "standing_rules",
    ];

    let has_echo_phrase = ECHO_PHRASES.iter().any(|p| reply_lower.contains(p));
    let has_leaked_token = INTERNAL_TOKENS
        .iter()
        .any(|t| reply_lower.contains(t) && !user_lower.contains(t));
    if (has_echo_phrase || has_leaked_token) && low_user_overlap {
        return true;
    }

    // Condition B: high overlap of content words with context notes while
    // ignoring the latest user turn.
    if user_cw.len() < 3 || reply_cw.len() < 8 || asks_to_recall_context(&user_lower) {
        return false;
    }
    let very_low_user_overlap = user_hits == 0 || (user_hits == 1 && user_cw.len() >= 6);
    if !very_low_user_overlap {
        return false;
    }
    let mut ctx_only_cw = std::collections::BTreeSet::new();
    for block in context_blocks {
        for word in content_words(block) {
            if !user_cw.contains(&word) {
                ctx_only_cw.insert(word);
            }
        }
    }
    let ctx_hits = reply_cw.intersection(&ctx_only_cw).count();
    ctx_hits >= 5 && ctx_hits * 100 / reply_cw.len() >= 35
}

/// Word spans as byte offsets plus the lowercase word.
fn echo_spans(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in text.char_indices() {
        if ch.is_alphanumeric() || ch == '\'' || ch == '\u{2019}' {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(from) = start.take() {
            out.push((from, i, text[from..i].to_ascii_lowercase()));
        }
    }
    if let Some(from) = start {
        out.push((from, text.len(), text[from..].to_ascii_lowercase()));
    }
    out
}

/// The reply the host shows, with a failed attempt cut back to the length
/// before that attempt. Text before a tool stays: the next text after a tool
/// starts a new attempt, and a drop removes only that attempt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplyAccum {
    reply: String,
    /// Length kept when the current attempt is dropped.
    mark: usize,
    /// A tool was seen; the next text starts a new attempt.
    after_tool: bool,
    /// Byte offsets where a tool split the reply into a new segment.
    /// `segments()` returns the slices between 0, these cuts, and `reply.len()`.
    cuts: Vec<usize>,
}

impl ReplyAccum {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.reply
    }

    /// The segment the next [`Self::push_text`] adds to.
    pub fn open_segment(&self) -> &str {
        if self.after_tool {
            return "";
        }
        let start = self.cuts.iter().copied().max().unwrap_or(0);
        self.reply.get(start..).unwrap_or("")
    }

    pub fn push_text(&mut self, text: &str) {
        if self.after_tool {
            self.mark = self.reply.len();
            if self.mark > 0 && self.cuts.last().copied() != Some(self.mark) {
                self.cuts.push(self.mark);
            }
            self.after_tool = false;
        }
        self.reply.push_str(text);
    }

    pub fn saw_tool(&mut self) {
        self.after_tool = true;
    }

    pub fn drop_draft(&mut self) {
        self.reply.truncate(self.mark);
        self.cuts.retain(|&cut| cut <= self.mark);
        self.after_tool = false;
    }

    /// Swap the whole reply (a heavy-skill replacement) and treat it as kept.
    pub fn replace(&mut self, text: impl Into<String>) {
        self.reply = text.into();
        self.mark = self.reply.len();
        self.after_tool = false;
        // A wholesale replace is one segment (caller may re-cut via saw_tool).
        self.cuts.clear();
    }

    /// Assistant bubbles around tools: one segment per stretch of text that
    /// was not interrupted by a tool card. Empty segments are dropped.
    pub fn segments(&self) -> Vec<String> {
        if self.reply.is_empty() {
            return Vec::new();
        }
        let mut bounds = self.cuts.clone();
        bounds.retain(|&cut| cut > 0 && cut < self.reply.len());
        bounds.sort_unstable();
        bounds.dedup();
        let mut out = Vec::with_capacity(bounds.len() + 1);
        let mut start = 0usize;
        for cut in bounds {
            if cut > start {
                let part = self.reply[start..cut].to_string();
                if !part.is_empty() {
                    out.push(part);
                }
            }
            start = cut;
        }
        if start < self.reply.len() {
            let part = self.reply[start..].to_string();
            if !part.is_empty() {
                out.push(part);
            }
        }
        if out.is_empty() && !self.reply.is_empty() {
            out.push(self.reply.clone());
        }
        out
    }

    /// Correct the current attempt's visible text without advancing [`Self::mark`].
    /// Used for stream `TextReplace` so [`Self::drop_draft`] can still discard it.
    /// Replaces only the slice after `mark` (kept words from earlier steps stay).
    pub fn correct(&mut self, text: impl Into<String>) {
        self.reply.truncate(self.mark);
        self.reply.push_str(&text.into());
        self.after_tool = false;
    }
}

/// Minimum size for a whitespace-separated half-repeat to fold. Short
/// choruses (`No.\n\nNo.`, `haha`) stay intact.
pub const REPEAT_MIN_CHARS: usize = 40;
/// Minimum word count for a whitespace-separated half-repeat to fold.
pub const REPEAT_MIN_WORDS: usize = 6;

/// Separators that may sit between two identical copies of one reply.
const REPEAT_SEPARATORS: &[&str] = &["\n\n", "\r\n", "\n", " ", "\t"];

/// True when the user explicitly asked the model to repeat text. Pass the
/// result into [`collapse_exact_repeat_with`] so a requested double stays.
pub fn user_asked_to_repeat(user_text: &str) -> bool {
    let lower = user_text.to_ascii_lowercase();
    let needles = [
        "say it twice",
        "say that twice",
        "say this twice",
        "repeat this",
        "repeat that",
        "repeat it",
        "write it two times",
        "write it twice",
        "say it two times",
        "say that two times",
        "two times",
        "verbatim",
        "word for word",
        "copy this",
        "quote this",
        "lyrics",
    ];
    needles.iter().any(|n| lower.contains(n))
}

/// True when `text` looks like fenced/indented code, a table, or a block quote.
/// Those shapes keep every line, including intentional repeats.
fn looks_like_structured_markdown(text: &str) -> bool {
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        return true;
    }
    let mut codeish = 0usize;
    let mut tableish = 0usize;
    let mut quoteish = 0usize;
    let mut lines = 0usize;
    for line in text.lines() {
        lines += 1;
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") || line.starts_with("    ") || line.starts_with('\t')
        {
            codeish += 1;
        }
        if t.starts_with('|') {
            tableish += 1;
        }
        if t.starts_with('>') {
            quoteish += 1;
        }
    }
    if lines == 0 {
        return false;
    }
    codeish * 2 >= lines || tableish * 2 >= lines || quoteish * 2 >= lines
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().filter(|w| !w.is_empty()).count()
}

fn is_substantial_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    trimmed.chars().count() >= REPEAT_MIN_CHARS && word_count(trimmed) >= REPEAT_MIN_WORDS
}

fn unit_ends_sentence(unit: &str) -> bool {
    unit.trim_end().ends_with(['.', '!', '?'])
}

/// Fold an exact half-repeat with no separator when the unit ends a sentence.
fn collapse_glued_half(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 2 || !chars.len().is_multiple_of(2) {
        return None;
    }
    let mid = chars.len() / 2;
    if chars[..mid] != chars[mid..] {
        return None;
    }
    let unit: String = chars[..mid].iter().collect();
    if unit_ends_sentence(&unit) || is_substantial_unit(&unit) {
        return Some(unit);
    }
    None
}

/// Fold two identical copies separated by whitespace when the unit is substantial.
fn collapse_separated_half(text: &str) -> Option<String> {
    for sep in REPEAT_SEPARATORS {
        // Prefer the midpoint split so `A\n\nA` wins over a short prefix match.
        let chars: Vec<char> = text.chars().collect();
        let sep_chars: Vec<char> = sep.chars().collect();
        if chars.len() <= sep_chars.len() {
            continue;
        }
        // Try every cut that leaves equal halves around `sep`.
        let total = chars.len();
        let sep_len = sep_chars.len();
        let body = total.saturating_sub(sep_len);
        if body >= 2 && body.is_multiple_of(2) {
            let half = body / 2;
            if chars[half..half + sep_len] == sep_chars[..]
                && chars[..half] == chars[half + sep_len..]
            {
                let unit: String = chars[..half].iter().collect();
                if is_substantial_unit(&unit) {
                    return Some(unit);
                }
            }
        }
        // Also accept unit+sep+unit when the separator sits anywhere once the
        // two sides match exactly (covers odd-length Unicode edge cases).
        if let Some(at) = text.find(sep) {
            let (left, rest) = text.split_at(at);
            let right = &rest[sep.len()..];
            if !left.is_empty() && left == right && is_substantial_unit(left) {
                return Some(left.to_string());
            }
        }
    }
    None
}

/// Fold the last two whole `\n\n` segments when they are identical and substantial.
fn collapse_last_two_segments(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.split("\n\n").collect();
    if parts.len() < 2 {
        return None;
    }
    let a = parts[parts.len() - 2];
    let b = parts[parts.len() - 1];
    if a.is_empty() || a != b || !is_substantial_unit(a) {
        return None;
    }
    let mut kept = parts[..parts.len() - 1].join("\n\n");
    if kept.ends_with("\n\n") {
        kept.truncate(kept.len() - 2);
    }
    Some(kept)
}

/// A reply that is the same sentence twice (`Hey there.Hey there.`) keeps one.
/// Also folds substantial copies separated by spaces, tabs, or newlines.
pub fn collapse_exact_repeat(text: &str) -> String {
    collapse_exact_repeat_with(text, false)
}

/// Like [`collapse_exact_repeat`], but keeps the text when `keep_repeat` is set
/// (the user asked for a deliberate repetition).
pub fn collapse_exact_repeat_with(text: &str, keep_repeat: bool) -> String {
    if keep_repeat || text.chars().count() < 2 {
        return text.to_string();
    }
    if looks_like_structured_markdown(text) {
        return text.to_string();
    }
    if let Some(unit) = collapse_glued_half(text) {
        return unit;
    }
    if let Some(unit) = collapse_separated_half(text) {
        return unit;
    }
    if let Some(kept) = collapse_last_two_segments(text) {
        return kept;
    }
    text.to_string()
}

/// True when a streamed chunk is worth running the full collapse (sentence end
/// or a whitespace boundary that might close a separated half-repeat).
pub fn ends_for_collapse(text: &str) -> bool {
    let t = text.trim_end();
    if t.is_empty() {
        return false;
    }
    unit_ends_sentence(t) || text.ends_with([' ', '\t', '\n', '\r'])
}

/// Drop “an image is attached” narration. Cabin eyes / a drop already sent the frame.
/// Also strips raw `<chips>` markup so reply-chip trailers never show in the
/// thought process, and any run of prompt text the model echoed.
pub fn scrub_thought(text: &str) -> String {
    let text = strip_known_prompt_echo(text);
    let text = crate::turn_timeline::thought_text(&text);
    let (text, _) = crate::chip_trailer::split_chip_trailer(&text);
    let mut out = String::new();
    for chunk in split_thought_chunks(&text) {
        if thought_chunk_is_attach_noise(chunk)
            || thought_chunk_is_false_no_computer(chunk)
            || thought_chunk_is_mode_chatter(chunk)
            || thought_chunk_is_chip_markup(chunk)
        {
            continue;
        }
        out.push_str(chunk);
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

/// A thought chunk that is only leftover chip-trailer markup or a chip line.
fn thought_chunk_is_chip_markup(chunk: &str) -> bool {
    let t = chunk.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower == "<chips>" || lower == "</chips>" || lower.starts_with("<chips>") {
        return true;
    }
    // kind|target|label lines that leaked from a chips block.
    let parts: Vec<&str> = t.splitn(3, '|').collect();
    if parts.len() == 3 {
        let kind = parts[0].trim().to_ascii_lowercase();
        if kind == "ask" || kind == "open" {
            return true;
        }
    }
    false
}

pub(crate) fn split_thought_chunks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, ch) in text.char_indices() {
        if ch == '.' || ch == '!' || ch == '?' || ch == '\n' {
            let end = i + ch.len_utf8();
            if end <= bytes.len() {
                out.push(&text[start..end]);
                start = end;
            }
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The model talking about the app's own reply modes ("checklist mode does
/// not apply", "stay in casual chat mode", "wait for a specific ask"). Those
/// words come from its instructions, not from the person, so they never show.
fn thought_chunk_is_mode_chatter(chunk: &str) -> bool {
    const MODE: [&str; 16] = [
        "checklist mode",
        "chat mode",
        "casual mode",
        "task mode",
        "repair mode",
        "talk mode",
        "talk style",
        "reply mode",
        "mode does not apply",
        "mode doesn't apply",
        "a specific ask",
        "an explicit ask",
        "no explicit task",
        "no task was requested",
        "rather than a task request",
        "not a task request",
    ];
    let t = chunk.to_lowercase().replace('\u{2019}', "'");
    MODE.iter().any(|p| t.contains(p))
}

fn thought_chunk_is_false_no_computer(chunk: &str) -> bool {
    let t = chunk.to_ascii_lowercase();
    if t.trim().is_empty() {
        return false;
    }
    let no_access = t.contains("don't have")
        || t.contains("do not have")
        || t.contains("can't access")
        || t.contains("cannot access")
        || t.contains("no direct access")
        || t.contains("don't have direct access")
        || t.contains("do not have direct access");
    let target = t.contains("file system")
        || t.contains("filesystem")
        || t.contains("your computer")
        || t.contains("your files")
        || t.contains("move files around")
        || t.contains("on your computer");
    let cop_out = t.contains("exact commands to run on your computer")
        || (t.contains("give you") && t.contains("plan") && t.contains("command"));
    (no_access && target) || cop_out
}

fn thought_chunk_is_attach_noise(chunk: &str) -> bool {
    let t = chunk.to_ascii_lowercase();
    if t.trim().is_empty() {
        return false;
    }
    [
        "image attached",
        "attached an image",
        "attached a image",
        "an image is attached",
        "image is attached",
        "there's an image",
        "there is an image",
        "user attached",
        "you attached",
        "uploaded an image",
        "sent an image",
        "provided an image",
        "image was attached",
        "attached image",
        "image you attached",
        "image you just",
        "you just dropped",
        "you dropped",
        "you uploaded",
        "screenshot attached",
        "picture attached",
        "picture was attached",
        "photo attached",
    ]
    .iter()
    .any(|n| t.contains(n))
}

/// One way a model writes its thinking inside the reply text.
#[derive(Debug)]
struct ThoughtTag {
    open: &'static str,
    /// Any of these ends the block.
    close: &'static [&'static str],
    /// Counts only before the reply's own words: `<thought>` is also plain XML
    /// a person can ask for.
    leading: bool,
    /// A second opener inside the block opens a block of its own, so the
    /// first closer after it ends only the inner one.
    nests: bool,
}

const HARMONY_ANALYSIS: &str = "<|channel|>analysis<|message|>";
const HARMONY_ANALYSIS_TO: &str = "<|channel|>analysis to=assistant<|message|>";
const HARMONY_COMMENTARY: &str = "<|channel|>commentary<|message|>";
const HARMONY_COMMENTARY_TO: &str = "<|channel|>commentary to=assistant<|message|>";
const HARMONY_FINAL: &str = "<|channel|>final<|message|>";
/// Harmony's own frame tokens, dropped once a reply is known to be Harmony.
const HARMONY_FRAME: &[&str] = &[
    HARMONY_FINAL,
    HARMONY_COMMENTARY,
    HARMONY_COMMENTARY_TO,
    "<|start|>assistant",
    "<|end|>",
    "<|return|>",
];
const MUSE_SELF: &str = "to=self<|message|>";
const MUSE_USER: &str = "to=user<|message|>";
/// Muse Glimmer's frame tokens, dropped once a reply is known to be Muse.
const MUSE_FRAME: &[&str] = &[
    MUSE_USER,
    "to=commentary<|message|>",
    "<|start|>assistant",
    "<|eom|>",
    "<|eot|>",
];
/// The markers that say a reply with no thinking is framed, and as what.
const FRAME_MARKS: &[(&str, &[&str])] = &[(HARMONY_FINAL, HARMONY_FRAME), (MUSE_USER, MUSE_FRAME)];

const THOUGHT_TAGS: &[ThoughtTag] = &[
    // Hermes, Qwen, Nemotron, DeepSeek.
    ThoughtTag {
        open: "<think>",
        close: &["</think>"],
        leading: false,
        nests: true,
    },
    ThoughtTag {
        open: "<thinking>",
        close: &["</thinking>"],
        leading: false,
        nests: true,
    },
    ThoughtTag {
        open: "<thought>",
        close: &["</thought>"],
        leading: true,
        nests: true,
    },
    ThoughtTag {
        open: "<analysis>",
        close: &["</analysis>"],
        leading: false,
        nests: true,
    },
    // Mistral, Ministral, Devstral.
    ThoughtTag {
        open: "[THINK]",
        close: &["[/THINK]"],
        leading: true,
        nests: true,
    },
    // Gemma 4.
    ThoughtTag {
        open: "<|channel>thought",
        close: &["<channel|>"],
        leading: false,
        nests: true,
    },
    ThoughtTag {
        open: "<|thought|>",
        close: &["<|/thought|>", "<channel|>", "<|thought|>"],
        leading: false,
        nests: false,
    },
    // gpt-oss / Harmony analysis (and commentary as activity, not answer).
    ThoughtTag {
        open: HARMONY_ANALYSIS,
        close: &["<|end|>", HARMONY_FINAL],
        leading: false,
        nests: false,
    },
    ThoughtTag {
        open: HARMONY_ANALYSIS_TO,
        close: &["<|end|>", HARMONY_FINAL],
        leading: false,
        nests: false,
    },
    ThoughtTag {
        open: HARMONY_COMMENTARY,
        close: &["<|end|>", HARMONY_FINAL],
        leading: false,
        nests: false,
    },
    ThoughtTag {
        open: HARMONY_COMMENTARY_TO,
        close: &["<|end|>", HARMONY_FINAL],
        leading: false,
        nests: false,
    },
    // Muse Glimmer.
    ThoughtTag {
        open: MUSE_SELF,
        close: &["<|eom|>", "<|eot|>"],
        leading: false,
        nests: false,
    },
];

/// Where the words of the thinking that opens at `at` start, and where the
/// block ends. No end means it never closes. `spoke` says the reply's own words
/// have started. `past_call` says where the call around a place ends.
pub(crate) fn thinking_at(
    text: &str,
    at: usize,
    spoke: bool,
    mut past_call: impl FnMut(usize) -> Option<usize>,
) -> Option<(usize, Option<usize>)> {
    let (tag, from) = THOUGHT_TAGS
        .iter()
        .filter(|tag| !(tag.leading && spoke))
        .find_map(|tag| {
            // Muse's opener has a word in front of its bracket.
            let start = at.checked_sub(tag.open.find(['<', '['])?)?;
            let opens = text.get(start..)?.starts_with(tag.open)
                && !crate::reply_code::quoted(text, start, tag.open);
            opens.then_some((tag, start + tag.open.len()))
        })?;
    let nested = tag.nests.then_some(tag.open);
    let (mut depth, mut words, mut end, mut next) = (1, false, None, from);
    while let Some((step, token)) =
        first_tag(&text[next..], tag.close.iter().copied().chain(nested))
    {
        let found = next + step;
        words |= !text[next..found].trim().is_empty();
        if let Some(end) = past_call(found) {
            next = end;
            continue;
        }
        next = found + token.len();
        if crate::reply_code::quoted(text, found, token) {
            continue;
        }
        if nested == Some(token) {
            depth += usize::from(words);
            continue;
        }
        depth -= 1;
        end = Some(next);
        if depth == 0 {
            break;
        }
    }
    Some((from, end))
}

/// The first of `tags` in `s`, with where it starts.
fn first_tag<'a>(s: &str, tags: impl IntoIterator<Item = &'a str>) -> Option<(usize, &'a str)> {
    tags.into_iter()
        .filter_map(|tag| s.find(tag).map(|at| (at, tag)))
        .min_by_key(|(at, _)| *at)
}

/// Splits a whole reply into its thinking and its words. Text with no thinking
/// markup comes back untouched as the words.
pub fn split_thought(content: &str) -> (String, String) {
    let t = content.trim_start();
    if let Some(rest) = t.strip_prefix("THINKING:") {
        let rest = rest.strip_prefix('\n').unwrap_or(rest);
        if let Some((thought, body)) = rest.split_once("\n\n") {
            return (thought.trim().to_string(), body.to_string());
        }
        return (rest.trim().to_string(), String::new());
    }
    let mut fold = ThinkTagFold::new();
    let mut out = fold.push(t);
    let tail = fold.finish();
    if !fold.folded {
        return (String::new(), content.to_string());
    }
    out.thought.push_str(&tail.thought);
    out.body.push_str(&tail.body);
    (out.thought.trim().to_string(), out.body.trim().to_string())
}

/// Pieces of a streamed reply after `<think>` tags are folded out.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ThinkTagOut {
    /// Text that belongs in the Thought process panel.
    pub thought: String,
    /// Text that belongs in the reply bubble.
    pub body: String,
}

/// The thinking block being read.
#[derive(Debug, Clone)]
struct ThoughtBlock {
    tag: &'static ThoughtTag,
    /// Openers still waiting for a closer.
    depth: usize,
    /// The block has words, so another opener is nested and not a doubled one
    /// (a template and the model can both write the first `<think>`).
    words: bool,
    /// Text after an inner closer while the outer block still looks open. It
    /// is thinking if one more closer comes, and the reply if none does.
    unsure: Option<String>,
}

/// Folds thinking written into the reply text ([`THOUGHT_TAGS`]) out of a
/// streaming content path. Tags may arrive split across chunks and may nest;
/// an unclosed block at [`Self::finish`] stays in `thought` and never in `body`.
#[derive(Debug, Default, Clone)]
pub struct ThinkTagFold {
    hold: String,
    block: Option<ThoughtBlock>,
    /// A block just closed: blank space before the next words is dropped
    /// (Hermes puts a blank line after `</think>`).
    trim: bool,
    /// The reply's own words have started.
    spoke: bool,
    /// The last reply text ended in the middle of a line.
    midline: bool,
    /// A block closed right after a word: the next words start a new line.
    joint: bool,
    /// An earlier block had words: the next one starts a new paragraph.
    thought_before: bool,
    /// Frame tokens to drop, once a marker showed which family wrote this.
    frame: &'static [&'static str],
    /// Some markup was taken out.
    folded: bool,
}

impl ThinkTagFold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold the next content delta. Incomplete tag prefixes stay held until
    /// the next push or [`Self::finish`].
    pub fn push(&mut self, delta: &str) -> ThinkTagOut {
        if delta.is_empty() {
            return ThinkTagOut::default();
        }
        self.hold.push_str(delta);
        self.drain(false)
    }

    /// End of the stream: emit everything still held. An open think block
    /// with no close tag goes entirely to `thought`.
    pub fn finish(&mut self) -> ThinkTagOut {
        self.drain(true)
    }

    fn drain(&mut self, finish: bool) -> ThinkTagOut {
        let mut out = ThinkTagOut::default();
        loop {
            if let Some(tag) = self.block.as_ref().map(|b| b.tag) {
                let nested = tag.nests.then_some(tag.open);
                let ends = || tag.close.iter().copied().chain(nested);
                if let Some((at, token)) = first_tag(&self.hold, ends()) {
                    let text: String = self.hold.drain(..at).collect();
                    self.hold.drain(..token.len());
                    self.think(&mut out, &text, true);
                    self.turn(nested == Some(token));
                    continue;
                }
                let text = self.release(finish, ends());
                self.think(&mut out, &text, false);
                if finish {
                    let unsure = self.block.take().and_then(|b| b.unsure);
                    self.trim = true;
                    self.joint = self.midline;
                    self.say(&mut out, unsure.unwrap_or_default().trim_start());
                }
                break;
            }
            if self.trim {
                let skip = self.hold.len() - self.hold.trim_start().len();
                self.hold.drain(..skip);
                self.trim = self.hold.is_empty();
            }
            let marks = FRAME_MARKS.iter().map(|(mark, _)| *mark);
            let markup = || marks.clone().chain(self.frame.iter().copied());
            // Words in front of a leading-only tag make it plain text.
            let opener = THOUGHT_TAGS
                .iter()
                .filter_map(|tag| self.hold.find(tag.open).map(|at| (at, tag)))
                .filter(|(at, tag)| {
                    !tag.leading || (!self.spoke && self.hold[..*at].trim().is_empty())
                })
                .min_by_key(|(at, _)| *at);
            let dropped = first_tag(&self.hold, markup());
            match (opener, dropped) {
                (Some((at, tag)), d) if d.is_none_or(|(drop, _)| at < drop) => {
                    let text: String = self.hold.drain(..at).collect();
                    self.say(&mut out, &text);
                    self.hold.drain(..tag.open.len());
                    match tag.open {
                        HARMONY_ANALYSIS
                        | HARMONY_ANALYSIS_TO
                        | HARMONY_COMMENTARY
                        | HARMONY_COMMENTARY_TO => self.frame = HARMONY_FRAME,
                        MUSE_SELF => self.frame = MUSE_FRAME,
                        _ => {}
                    }
                    self.folded = true;
                    self.block = Some(ThoughtBlock {
                        tag,
                        depth: 1,
                        words: false,
                        unsure: None,
                    });
                    continue;
                }
                (_, Some((at, token))) => {
                    let text: String = self.hold.drain(..at).collect();
                    self.say(&mut out, &text);
                    self.hold.drain(..token.len());
                    if let Some((_, frame)) = FRAME_MARKS.iter().find(|(mark, _)| *mark == token) {
                        self.frame = frame;
                    }
                    self.folded = true;
                    continue;
                }
                _ => {}
            }
            let opens = THOUGHT_TAGS.iter().map(|tag| tag.open);
            let tags: Vec<&str> = opens.chain(markup()).collect();
            let text = self.release(finish, tags.into_iter());
            self.say(&mut out, &text);
            break;
        }
        out
    }

    /// Moves one opener or closer through the open block.
    fn turn(&mut self, opened: bool) {
        let Some(block) = &mut self.block else {
            return;
        };
        if opened {
            block.depth += usize::from(block.words);
            return;
        }
        block.depth -= 1;
        if block.depth > 0 {
            block.unsure = Some(String::new());
            return;
        }
        self.thought_before |= block.words;
        self.block = None;
        self.trim = true;
        self.joint = self.midline;
    }

    /// Adds `text` to the thinking. `settled` means a tag followed it, so text
    /// held as unsure is known to be thinking too.
    fn think(&mut self, out: &mut ThinkTagOut, text: &str, settled: bool) {
        let Some(block) = &mut self.block else {
            return;
        };
        let text = match &mut block.unsure {
            Some(held) => {
                held.push_str(text);
                if !settled {
                    return;
                }
                block.unsure.take().unwrap_or_default()
            }
            None => text.to_string(),
        };
        if !block.words && !text.trim().is_empty() {
            block.words = true;
            if self.thought_before {
                out.thought.push_str("\n\n");
            }
        }
        out.thought.push_str(&text);
    }

    /// Adds `text` to the reply.
    fn say(&mut self, out: &mut ThinkTagOut, text: &str) {
        if text.is_empty() {
            return;
        }
        if !text.trim().is_empty() {
            if std::mem::take(&mut self.joint) {
                out.body.push('\n');
            }
            self.spoke = true;
        }
        self.midline = self.spoke && !text.ends_with(char::is_whitespace);
        out.body.push_str(text);
    }

    /// Takes what is held, less a tail that may still grow into one of `tags`.
    fn release<'a>(&mut self, finish: bool, tags: impl Iterator<Item = &'a str>) -> String {
        let keep = if finish {
            0
        } else {
            tags.map(|tag| tag_prefix_hold(&self.hold, tag))
                .max()
                .unwrap_or(0)
        };
        let emit = self.hold.len() - keep;
        self.hold.drain(..emit).collect()
    }
}

/// How many trailing bytes of `s` are a non-empty proper prefix of `tag`.
fn tag_prefix_hold(s: &str, tag: &str) -> usize {
    let max = s.len().min(tag.len().saturating_sub(1));
    for n in (1..=max).rev() {
        if tag.as_bytes().starts_with(&s.as_bytes()[s.len() - n..]) {
            return n;
        }
    }
    0
}

/// Quote a visible message into the composer so Reply can continue the thread.
pub fn quote_for_reply(body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for line in body.lines() {
        out.push('>');
        if !line.is_empty() {
            out.push(' ');
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Rows whose text holds `query`, ignoring case. A blank query finds nothing.
pub fn chat_find_rows<'a>(bodies: impl IntoIterator<Item = &'a str>, query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    bodies
        .into_iter()
        .enumerate()
        .filter(|(_, body)| body.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect()
}

/// Step through `len` hits. Wraps at both ends.
pub fn chat_find_step(pick: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let pick = pick.min(len - 1);
    if forward {
        (pick + 1) % len
    } else {
        (pick + len - 1) % len
    }
}

/// Count beside the find box: "2 of 5", "No matches", or nothing while blank.
pub fn chat_find_label(pick: usize, len: usize, query: &str) -> String {
    if query.trim().is_empty() {
        String::new()
    } else if len == 0 {
        "No matches".into()
    } else {
        format!("{} of {len}", pick.min(len - 1) + 1)
    }
}

/// What deleting one chat bubble takes out of a transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleDelete {
    /// The ask at message `at`. `later` counts the same ask (whitespace
    /// aside) sent again after it, so the saved history finds this one.
    Ask { at: usize, later: usize },
    /// The whole reply to an ask: messages `from..to`, tool results and
    /// cabin notes included. `ask` is the ask it answers, as `(at, later)`;
    /// `None` is a reply before any ask.
    Reply {
        from: usize,
        to: usize,
        ask: Option<(usize, usize)>,
    },
}

/// The messages behind bubble `view` of `views`, which [`visible_chat_refs`]
/// built from `messages`. An ask is one message; any other bubble stands for
/// the reply it is part of, up to the next ask.
pub fn bubble_delete(
    messages: &[(&str, &str)],
    views: &[ChatView],
    view: usize,
) -> Option<BubbleDelete> {
    let shown = views.get(view)?;
    let asks: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, (role, content))| *role == "user" && !is_workload_user(content))
        .map(|(i, _)| i)
        .collect();
    let later = |k: usize| {
        let want = squash_ws(messages[asks[k]].1);
        asks[k + 1..]
            .iter()
            .filter(|&&i| squash_ws(messages[i].1) == want)
            .count()
    };
    let before = views[..view]
        .iter()
        .filter(|v| v.kind == ChatKind::User)
        .count();
    if shown.kind == ChatKind::User {
        let at = *asks.get(before)?;
        return Some(BubbleDelete::Ask {
            at,
            later: later(before),
        });
    }
    let to = asks.get(before).copied().unwrap_or(messages.len());
    let (from, ask) = match before.checked_sub(1) {
        Some(k) => (asks.get(k)? + 1, Some((asks[k], later(k)))),
        None => (0, None),
    };
    (from < to).then_some(BubbleDelete::Reply { from, to, ask })
}

fn squash_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)] // pins design constants
    fn the_tail_is_where_a_chat_opens() {
        // 400px of transcript in a 200px pane: 200px of scroll to give away.
        assert!(
            !scrolled_off_tail(200.0, 400.0, 200.0, CHAT_TAIL_SLACK),
            "sitting on the newest message is not scrolled away"
        );
        assert!(
            !scrolled_off_tail(160.0, 400.0, 200.0, CHAT_TAIL_SLACK),
            "a nudge inside the slack still reads as the tail"
        );
        assert!(
            scrolled_off_tail(0.0, 400.0, 200.0, CHAT_TAIL_SLACK),
            "the top of a long chat is scrolled away from the newest message"
        );
        assert!(
            !scrolled_off_tail(0.0, 180.0, 200.0, CHAT_TAIL_SLACK),
            "a chat shorter than the pane is already showing everything"
        );
        assert!(
            !scrolled_off_tail(0.0, 230.0, 200.0, CHAT_TAIL_SLACK),
            "a chat barely taller than the pane must not flash the button"
        );
        assert!(
            CHAT_TAIL_FRAMES >= 2,
            "one frame lands before the layout does"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(v: &[ChatView]) -> Vec<ChatKind> {
        v.iter().map(|x| x.kind).collect()
    }

    #[test]
    fn prompt_echo_drops_the_hidden_block_sentence_and_keeps_the_sick_line() {
        let echo = "End every reply with a hidden block the app turns into tap buttons";
        assert_eq!(strip_known_prompt_echo(echo), "");
        assert_eq!(
            strip_known_prompt_echo("Rough week, sorry you're sick."),
            "Rough week, sorry you're sick."
        );
        let mixed = format!("{echo}. Rough week, sorry you're sick.");
        assert_eq!(
            strip_known_prompt_echo(&mixed),
            "Rough week, sorry you're sick."
        );
        assert_eq!(collapse_exact_repeat("Hey there.Hey there."), "Hey there.");
        assert_eq!(collapse_exact_repeat("Hey there."), "Hey there.");
        assert_eq!(collapse_exact_repeat("haha"), "haha");
    }

    #[test]
    fn prompt_paraphrase_catches_reported_reply_and_context_recitation() {
        let user_prompt =
            "generate me a detailed 3d printable model of a demon skull using black and red pla";
        let reported_reply = "I see what you've laid out regarding your environment. \
            You prefer PowerShell's HOST_CMD, Windows Updates and System File Checker. \
            I have logged these preferences and system details.";
        let sys_ctx = "It runs Windows, and the shell tool is Windows PowerShell. \
            What you have learned about them. Use it. Do not recite it. \
            Windows Updates and System File Checker troubleshooting.";

        // Reported reply is caught both with full context and minimal context.
        assert!(is_prompt_paraphrase(
            reported_reply,
            user_prompt,
            &[sys_ctx]
        ));
        assert!(is_prompt_paraphrase(reported_reply, user_prompt, &[]));

        // Paraphrase without the stock opener still caught via content-word overlap.
        let bare_paraphrase =
            "Windows PowerShell runs on this setup, and Windows Updates plus System File Checker are ready.";
        assert!(is_prompt_paraphrase(
            bare_paraphrase,
            user_prompt,
            &[sys_ctx]
        ));

        // Reply that actually answers the demon-skull ask while briefly mentioning Windows is NOT an echo.
        let good_reply = "I checked your Windows PowerShell setup and I'm building the detailed \
            3D printable demon skull model configured for black and red PLA.";
        assert!(!is_prompt_paraphrase(good_reply, user_prompt, &[sys_ctx]));

        // User explicitly asking about their Windows/PowerShell environment is NOT an echo.
        let env_ask = "What shell does my Windows environment use, and how do I run System File Checker?";
        assert!(!is_prompt_paraphrase(
            "This machine runs Windows PowerShell, and you can run System File Checker with sfc /scannow.",
            env_ask,
            &[sys_ctx]
        ));

        // Ordinary casual chat reply is NOT an echo.
        assert!(!is_prompt_paraphrase(
            "Doing pretty well, just hanging out. What's on your mind today?",
            "hey, how's it going",
            &[sys_ctx]
        ));

        // AC-6: exact 8-word copied run from the prompt is still stripped.
        let extra = "It runs Windows, and the shell tool is Windows PowerShell, so use PowerShell commands.";
        let idx = prompt_echo_index(&[extra]);
        let copied = "It runs Windows, and the shell tool is Windows PowerShell. Ready to help.";
        assert_eq!(strip_prompt_echo(copied, &idx), "Ready to help.");
    }

    #[test]
    fn prompt_paraphrase_keeps_answers_that_recall_saved_context() {
        let prefs = "What you have learned about them. They prefer concise responses, \
            dark themes, metric units, and Python examples.";
        let recall =
            "You prefer concise responses, dark themes, metric units, and Python examples.";
        assert!(!is_prompt_paraphrase(
            recall,
            "Remind me of my saved preferences.",
            &[prefs]
        ));
        for ask in [
            "What do you remember about me so far?",
            "What have you learned about my usual workflow?",
            "List everything stored in your memory.",
            "Can you summarize my current settings?",
            "What exactly are my current preferences?",
            "Tell me everything you know about me lately.",
        ] {
            assert!(
                !is_prompt_paraphrase(recall, ask, &[prefs]),
                "recall ask treated as echo: {ask:?}"
            );
        }

        let sys_ctx = "It runs Windows, and the shell tool is Windows PowerShell. \
            Windows Updates and System File Checker troubleshooting.";
        let echo = "Windows PowerShell runs on this setup, and Windows Updates plus System File Checker are ready.";
        for ask in [
            "generate me a detailed 3d printable model of a demon skull using black and red pla",
            "Remind me to water the tomatoes tomorrow",
            "Change my settings so the sidebar stays collapsed",
            "Save my preference for oat milk lattes",
            "Write a haiku about autumn rain",
        ] {
            assert!(
                is_prompt_paraphrase(echo, ask, &[sys_ctx]),
                "paraphrase missed on: {ask:?}"
            );
        }
        assert!(is_prompt_paraphrase(
            "You prefer PowerShell's HOST_CMD, Windows Updates and System File Checker.",
            "Remind me of my saved preferences.",
            &[sys_ctx]
        ));
    }

    #[test]
    fn prompt_paraphrase_ignores_hidden_chip_trailer_but_catches_real_echo_with_chips() {
        let user_prompt = "how do I set up the backup drive?";
        let rule_ctx = format!(
            "It runs Windows, and the shell tool is Windows PowerShell. \
             Windows Updates and System File Checker troubleshooting.\n{}",
            crate::chip_trailer::CHIP_TRAILER_RULE
        );
        let valid = "Plug it in, then pick it in Settings.\n";
        let valid_empty = format!("{valid}<chips>\n</chips>");
        let valid_malformed = format!("{valid}<chips>\nask|Explain step two|Explain step two");
        let valid_two = format!(
            "{valid}<chips>\n\
             ask|Explain the second step in more detail|Explain step two\n\
             open|automations|See automations\n\
             </chips>"
        );
        assert!(!is_prompt_paraphrase(valid, user_prompt, &[&rule_ctx]));
        assert!(!is_prompt_paraphrase(
            &valid_empty,
            user_prompt,
            &[&rule_ctx]
        ));
        assert!(!is_prompt_paraphrase(
            &valid_malformed,
            user_prompt,
            &[&rule_ctx]
        ));
        assert!(!is_prompt_paraphrase(&valid_two, user_prompt, &[&rule_ctx]));

        // Real context echo (Condition A opener and Condition B bare paraphrase)
        // must still be caught even with a populated <chips> block carrying
        // unrelated words that would dilute overlap if the trailer were counted.
        let dilute_chips = "\n<chips>\n\
            ask|alpha beta gamma delta epsilon zeta eta theta iota kappa|Alpha beta\n\
            ask|lambda mu nu xi omicron pi rho sigma tau upsilon|Lambda mu\n\
            open|printlab|Open Print Lab\n\
            </chips>";
        let echo_a = "I see what you've laid out regarding your environment. \
            You prefer Windows PowerShell, Windows Updates and System File Checker.";
        let echo_b = "Windows PowerShell runs on this setup, and Windows Updates plus System File Checker are ready.";
        assert!(is_prompt_paraphrase(echo_a, user_prompt, &[&rule_ctx]));
        assert!(is_prompt_paraphrase(
            &format!("{echo_a}{dilute_chips}"),
            user_prompt,
            &[&rule_ctx]
        ));
        assert!(is_prompt_paraphrase(echo_b, user_prompt, &[&rule_ctx]));
        assert!(is_prompt_paraphrase(
            &format!("{echo_b}{dilute_chips}"),
            user_prompt,
            &[&rule_ctx]
        ));

        // Visible prose that actually recites CHIP_TRAILER_RULE outside <chips>
        // tags is still caught.
        assert!(is_prompt_paraphrase(
            crate::chip_trailer::CHIP_TRAILER_RULE,
            user_prompt,
            &[&rule_ctx]
        ));
    }

    #[test]
    fn collapse_exact_repeat_handles_whitespace_separators() {
        let unit = "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
        assert!(unit.chars().count() >= REPEAT_MIN_CHARS);
        assert!(word_count(unit) >= REPEAT_MIN_WORDS);
        for sep in ["\n\n", "\n", "\r\n", " ", "\t"] {
            let doubled = format!("{unit}{sep}{unit}");
            assert_eq!(
                collapse_exact_repeat(&doubled),
                unit,
                "separator {sep:?} should fold"
            );
        }
        assert_eq!(collapse_exact_repeat(&format!("{unit}{unit}")), unit);
        // Short repeats stay.
        assert_eq!(collapse_exact_repeat("No.\n\nNo."), "No.\n\nNo.");
        assert_eq!(collapse_exact_repeat("haha\n\nhaha"), "haha\n\nhaha");
        // Embedded repeat inside a larger different reply stays.
        let mixed = format!("Intro.\n\n{unit}\n\n{unit}\n\nOutro that differs.");
        assert_eq!(collapse_exact_repeat(&mixed), mixed);
        // Last two whole segments that match fold; earlier text stays.
        let trailing = format!("Intro note.\n\n{unit}\n\n{unit}");
        assert_eq!(
            collapse_exact_repeat(&trailing),
            format!("Intro note.\n\n{unit}")
        );
    }

    #[test]
    fn collapse_exact_repeat_preserves_short_code_and_requested_repeats() {
        let code = "```\nline\nline\n```";
        assert_eq!(collapse_exact_repeat(code), code);
        let table = "| a | b |\n| - | - |\n| 1 | 2 |\n| 1 | 2 |";
        assert_eq!(collapse_exact_repeat(table), table);
        let quote = "> one line here that is long enough maybe\n> one line here that is long enough maybe";
        assert_eq!(collapse_exact_repeat(quote), quote);
        let unit = "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
        let doubled = format!("{unit}\n\n{unit}");
        assert_eq!(collapse_exact_repeat_with(&doubled, true), doubled);
        assert!(user_asked_to_repeat("please say it twice"));
        assert!(user_asked_to_repeat("Repeat this paragraph"));
        assert!(!user_asked_to_repeat("what color would you pick"));
    }

    #[test]
    fn reply_accum_segments_split_around_tools() {
        let mut fold = ReplyAccum::new();
        fold.push_text("Let me read the file.");
        fold.saw_tool();
        fold.push_text("The file is valid.");
        assert_eq!(
            fold.segments(),
            vec![
                "Let me read the file.".to_string(),
                "The file is valid.".to_string()
            ]
        );
        fold.drop_draft();
        assert_eq!(fold.segments(), vec!["Let me read the file.".to_string()]);
    }

    #[test]
    fn reply_accum_correct_keeps_draft_mark_for_drop() {
        let mut fold = ReplyAccum::new();
        fold.push_text("Kept.");
        fold.saw_tool();
        fold.push_text("Draft.");
        fold.correct("Draft fixed.");
        fold.drop_draft();
        assert_eq!(fold.text(), "Kept.");
    }

    #[test]
    fn deleting_a_bubble_names_one_ask_or_the_whole_reply_after_it() {
        let msgs: Vec<(&str, &str)> = vec![
            ("assistant", "welcome back"),
            ("user", "hi"),
            ("assistant", "hello"),
            ("user", "HOST_RESULT ok"),
            ("assistant", "done that"),
            ("user", "hi "),
            ("assistant", "hey again"),
            ("user", "bye"),
        ];
        let views = visible_chat_refs(msgs.iter().copied());
        let at = |kind: ChatKind, body: &str| {
            views
                .iter()
                .position(|v| v.kind == kind && v.body.contains(body))
                .unwrap()
        };
        // The greeting before any ask is a reply with no ask.
        assert_eq!(
            bubble_delete(&msgs, &views, at(ChatKind::Assistant, "welcome")),
            Some(BubbleDelete::Reply {
                from: 0,
                to: 1,
                ask: None
            })
        );
        // The first "hi" has one more "hi" after it, whitespace aside.
        let first_hi = views.iter().position(|v| v.kind == ChatKind::User).unwrap();
        assert_eq!(
            bubble_delete(&msgs, &views, first_hi),
            Some(BubbleDelete::Ask { at: 1, later: 1 })
        );
        // The reply to it runs through the tool result to the next real ask.
        assert_eq!(
            bubble_delete(&msgs, &views, at(ChatKind::Assistant, "done that")),
            Some(BubbleDelete::Reply {
                from: 2,
                to: 5,
                ask: Some((1, 1))
            })
        );
        assert_eq!(
            bubble_delete(&msgs, &views, at(ChatKind::User, "bye")),
            Some(BubbleDelete::Ask { at: 7, later: 0 })
        );
        assert_eq!(bubble_delete(&msgs, &views, views.len()), None);
    }

    #[test]
    fn user_facing_reply_hides_untrusted_web_search_fence() {
        let body = "Here are the hits.\n\n\
            Sources:\n\
            1. https://doc.rust-lang.org/stable/releases.html\n\n\
            <<<UNTRUSTED source=web_search nonce=deadbeef>>>\n\
            1. Doc\n   https://doc.rust-lang.org/stable/releases.html\n\
            <<<END_UNTRUSTED nonce=deadbeef>>>";
        let v = visible_chat(&[
            ("user".into(), "search rust".into()),
            ("assistant".into(), body.into()),
        ]);
        let reply = v
            .iter()
            .find(|x| x.kind == ChatKind::Assistant)
            .expect("assistant bubble");
        assert!(
            reply.body.contains("Sources:"),
            "answer + Sources stay: {}",
            reply.body
        );
        assert!(
            reply
                .body
                .contains("https://doc.rust-lang.org/stable/releases.html"),
            "{}",
            reply.body
        );
        assert!(
            !reply.body.contains("<<<UNTRUSTED"),
            "fence must not paint: {}",
            reply.body
        );
        assert!(
            !reply.body.contains("END_UNTRUSTED"),
            "close marker must not paint: {}",
            reply.body
        );
    }

    #[test]
    fn reply_drops_a_replayed_transcript_and_a_tool_dump() {
        let replay = "User:\nfix the cabin\nAssistant:\nI already started.\nAssistant:\nThe fix is in. Open the workboard to resume.";
        assert_eq!(
            assistant_prose(replay),
            "The fix is in. Open the workboard to resume."
        );
        let dump = "Here is the short version.\n```json\n{\"tool_call\": true}\n```\nThat is all.";
        let prose = assistant_prose(dump);
        assert!(prose.contains("short version"));
        assert!(prose.contains("That is all."));
        assert!(!prose.contains("tool_call"));
        assert_eq!(
            assistant_prose("```diff\n- old\n+ new\n```"),
            "Done. I kept the code and logs off this chat."
        );
        assert!(!assistant_prose("USER_FACT: prefers short answers").contains("USER_FACT"));
        // Older replies may still carry a BACKGROUND_TASK line; it stays hidden.
        assert_eq!(
            assistant_prose("Started it.\nBACKGROUND_TASK: rebuild the docs"),
            "Started it."
        );
    }

    #[test]
    fn hides_host_receipts_and_protocol_lines() {
        let msgs = vec![
            ("user".into(), "check the box".into()),
            (
                "assistant".into(),
                "THINKING:\nNeed a snapshot.\n\nI'll look.\nHOST_CMD: uname -a\nCOMPUTER_CMD: click 10 20\nVERIFY_OK\n".into(),
            ),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ uname -a\nLinux cabin 6.12\nexit 0".into(),
            ),
            ("user".into(), "HOST_DIFF:\ndiff — /tmp/a\n- old\n+ new\n".into()),
            ("assistant".into(), "You're on Linux cabin.".into()),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Assistant
            ]
        );
        assert_eq!(v[0].body, "check the box");
        assert!(v[1].body.contains("snapshot"));
        assert_eq!(v[1].title, "Thought");
        assert_eq!(v[2].body, "I'll look.");
        assert_eq!(v[2].title, "Thought");
        assert_eq!(v[3].body, "You're on Linux cabin.");
        assert!(!v[3].body.contains("HOST_CMD"));
        assert!(!v[3].body.contains("COMPUTER_CMD"));
        assert!(!v[3].body.contains("VERIFY_OK"));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("uname -a")));
        assert!(!v.iter().any(|x| x.body.contains("HOST_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("HOST_DIFF")));
        assert_eq!(
            v.iter().filter(|x| x.kind == ChatKind::Assistant).count(),
            1
        );
    }

    #[test]
    fn pending_host_cmd_stays_off_the_pane() {
        let msgs = vec![
            ("user".into(), "go".into()),
            ("assistant".into(), "On it.\nHOST_CMD: ls /tmp\n".into()),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(kinds(&v), vec![ChatKind::User, ChatKind::Thought]);
        assert_eq!(v[1].body, "On it.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("ls /tmp")));
    }

    #[test]
    fn refresh_last_stretch_keeps_earlier_turns() {
        let user = "first ask";
        let mid = "first answer";
        let ask = "second ask";
        let short = "Hi";
        let long = "Hi there, this grew while streaming.";
        let mut views = visible_chat(&[
            ("user".into(), user.into()),
            ("assistant".into(), mid.into()),
            ("user".into(), ask.into()),
            ("assistant".into(), short.into()),
        ]);
        let prefix = views.clone();
        let msgs = [
            ("user", user),
            ("assistant", mid),
            ("user", ask),
            ("assistant", long),
        ];
        let kept = refresh_last_stretch(&mut views, &msgs);
        assert_eq!(
            kept, 3,
            "the earlier turns and the last ask stay as they were"
        );
        assert_eq!(views[0].body, user);
        assert_eq!(views[1].body, mid);
        assert_eq!(views[2].body, ask);
        assert_eq!(views.last().map(|v| v.body.as_str()), Some(long));
        assert_eq!(prefix[0], views[0]);
        assert_eq!(prefix[1], views[1]);
        assert_eq!(prefix[2], views[2]);
    }

    #[test]
    fn chat_views_do_not_keep_an_8mb_body() {
        let huge = "word ".repeat(crate::attach::TEXT_FILE_CAP / 2);
        assert!(huge.len() > crate::attach::TEXT_FILE_CAP);
        let v = visible_chat(&[
            ("user".into(), "hi".into()),
            ("assistant".into(), huge.clone()),
        ]);
        let body = v
            .iter()
            .find(|x| x.kind == ChatKind::Assistant)
            .expect("assistant view")
            .body
            .len();
        assert!(
            body <= crate::attach::TEXT_FILE_CAP,
            "stream views must not clone an 8MB bubble: {body}"
        );
        let mut views = v;
        refresh_last_stretch(&mut views, &[("user", "hi"), ("assistant", huge.as_str())]);
        let refreshed = views
            .iter()
            .find(|x| x.kind == ChatKind::Assistant)
            .expect("refreshed assistant")
            .body
            .len();
        assert!(
            refreshed <= crate::attach::TEXT_FILE_CAP,
            "stretch refresh must not clone an 8MB bubble: {refreshed}"
        );
    }

    #[test]
    fn connector_work_stays_off_the_pane() {
        let msgs = vec![
            ("user".into(), "who am I".into()),
            ("assistant".into(), "CONNECTOR_CMD: github user\n".into()),
            (
                "user".into(),
                "CONNECTOR_RESULT (facts only):\ngithub user\nlogin: user".into(),
            ),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(kinds(&v), vec![ChatKind::User]);
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("CONNECTOR_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("CONNECTOR_CMD")));
        assert!(!v.iter().any(|x| x.body.contains("github user")));
    }

    #[test]
    fn saved_skill_note_sits_on_that_turn() {
        let msgs = vec![
            ("user".into(), "flash the pi".into()),
            ("assistant".into(), "Image written.".into()),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ dd if=a\n".into(),
            ),
            ("user".into(), SKILL_SAVED_MARK.into()),
        ];
        let v = visible_chat(&msgs);
        assert!(
            !v.iter().any(|x| x.body.contains(SKILL_SAVED_MARK)),
            "the marker stays out of the pane: {v:?}"
        );
        assert!(
            v.iter()
                .any(|x| x.kind == ChatKind::Assistant && x.body == SKILL_SAVED_NOTE),
            "the turn shows Saved as skill: {v:?}"
        );
        assert_eq!(visible_turn_count(&msgs), 1);
        assert!(stretch_saved_skill(
            msgs.iter().map(|(r, c)| (r.as_str(), c.as_str()))
        ));
        assert!(!stretch_saved_skill([("user", "flash the pi")]));
    }

    #[test]
    #[allow(clippy::assertions_on_constants)] // pins design constants
    fn consecutive_thoughts_cluster_tighter_than_chat() {
        assert_eq!(cluster_gap(true, true), THOUGHT_CLUSTER_GAP);
        assert_eq!(cluster_gap(true, false), CHAT_BLOCK_GAP);
        assert_eq!(cluster_gap(false, true), CHAT_BLOCK_GAP);
        assert!(THOUGHT_CLUSTER_GAP < CHAT_BLOCK_GAP);
        assert!(thought_shows_label(false));
        assert!(!thought_shows_label(true));
        assert!(thought_shows_acts(false));
        assert!(!thought_shows_acts(true));
    }

    #[test]
    fn thought_fold_three_states_leave_the_reply() {
        assert_eq!(ThoughtFold::default(), ThoughtFold::Expanded);
        assert!(ThoughtFold::Expanded.paints_body());
        assert!(ThoughtFold::Expanded.paints_row());
        assert!(!ThoughtFold::Minimized.paints_body());
        assert!(ThoughtFold::Minimized.paints_row());
        assert!(!ThoughtFold::Hidden.paints_body());
        assert!(!ThoughtFold::Hidden.paints_row());
        assert_eq!(thought_fold_controls(ThoughtFold::Expanded), &["Collapse"]);
        assert_eq!(thought_fold_controls(ThoughtFold::Minimized), &["Expand"]);
        assert!(thought_fold_controls(ThoughtFold::Hidden).is_empty());
        assert!(
            !thought_fold_controls(ThoughtFold::Expanded).contains(&"Hide")
                && !thought_fold_controls(ThoughtFold::Minimized).contains(&"Hide"),
            "Hide is not a thought-process control"
        );
        assert_eq!(
            ThoughtFold::Expanded.apply(ThoughtFoldAct::Minimize),
            ThoughtFold::Minimized
        );
        assert_eq!(
            ThoughtFold::Minimized.apply(ThoughtFoldAct::Expand),
            ThoughtFold::Expanded
        );
        assert_eq!(
            ThoughtFold::Expanded.apply(ThoughtFoldAct::Hide),
            ThoughtFold::Hidden
        );
        assert_eq!(
            ThoughtFold::Minimized.apply(ThoughtFoldAct::Hide),
            ThoughtFold::Hidden
        );
        assert_eq!(thought_control_act("Expand"), Some(ThoughtFoldAct::Expand));
        assert_eq!(
            thought_control_act("Collapse"),
            Some(ThoughtFoldAct::Minimize)
        );
        assert_eq!(
            thought_control_act("Minimize"),
            Some(ThoughtFoldAct::Minimize)
        );
        assert_eq!(thought_control_act("Hide"), Some(ThoughtFoldAct::Hide));
        assert_eq!(thought_control_act("Reply"), None);
        let mut session_a = [
            ThoughtFold::Expanded,
            ThoughtFold::Expanded,
            ThoughtFold::Expanded,
        ];
        let mut collapsed_a = false;
        assert!(apply_session_thought_act(
            &mut session_a,
            &mut collapsed_a,
            1,
            ThoughtFoldAct::Minimize,
        ));
        assert!(collapsed_a);
        assert_eq!(
            session_a,
            [
                ThoughtFold::Minimized,
                ThoughtFold::Minimized,
                ThoughtFold::Minimized,
            ]
        );
        assert!(!apply_session_thought_act(
            &mut session_a,
            &mut collapsed_a,
            0,
            ThoughtFoldAct::Expand,
        ));
        assert!(collapsed_a, "expand one must not clear the session fold");
        assert_eq!(session_a[0], ThoughtFold::Expanded);
        assert_eq!(session_a[1], ThoughtFold::Minimized);
        assert_eq!(session_a[2], ThoughtFold::Minimized);
        assert!(apply_session_thought_act(
            &mut session_a,
            &mut collapsed_a,
            0,
            ThoughtFoldAct::Minimize,
        ));
        assert!(session_a.iter().all(|f| *f == ThoughtFold::Minimized));
        let session_b = [ThoughtFold::Expanded, ThoughtFold::Expanded];
        let collapsed_b = false;
        assert!(
            !collapsed_b && session_b.iter().all(|f| *f == ThoughtFold::Expanded),
            "session B stays expanded when only A was collapsed"
        );
        assert!(!session_thoughts_start_collapsed(false, collapsed_b));
        assert!(session_thoughts_start_collapsed(false, collapsed_a));
        assert!(session_thoughts_start_collapsed(true, false));
        assert_eq!(effective_thought_fold(None, false), ThoughtFold::Expanded);
        assert_eq!(effective_thought_fold(None, true), ThoughtFold::Minimized);
        assert_eq!(
            effective_thought_fold(Some(ThoughtFold::Expanded), true),
            ThoughtFold::Expanded,
            "an opened thought stays open while the session default is collapsed"
        );
        assert_eq!(
            thought_fold_transition(ThoughtFold::Expanded, ThoughtFold::Minimized),
            Some(ThoughtFoldAct::Minimize)
        );
        assert_eq!(
            thought_fold_transition(ThoughtFold::Minimized, ThoughtFold::Expanded),
            Some(ThoughtFoldAct::Expand)
        );
        assert_eq!(
            thought_fold_transition(ThoughtFold::Minimized, ThoughtFold::Minimized),
            None
        );

        let views = visible_chat(&[
            ("user".into(), "check the session".into()),
            (
                "assistant".into(),
                "THINKING:\nNeed a snapshot of the restore path.\n\nI'll look at the session.\n"
                    .into(),
            ),
        ]);
        assert!(
            views.iter().any(|v| v.kind == ChatKind::Thought),
            "fixture must include a thought: {views:?}"
        );
        let reply = views
            .iter()
            .find(|v| v.kind == ChatKind::Assistant)
            .expect("reply");
        assert!(
            reply.body.contains("I'll look"),
            "fixture reply: {}",
            reply.body
        );
        for fold in [
            ThoughtFold::Expanded,
            ThoughtFold::Minimized,
            ThoughtFold::Hidden,
        ] {
            let drawn: Vec<_> = views
                .iter()
                .filter(|v| thought_fold_draws(v.kind, fold))
                .collect();
            assert!(
                drawn
                    .iter()
                    .any(|v| v.kind == ChatKind::Assistant && v.body == reply.body),
                "fold {fold:?} dropped the reply: {drawn:?}"
            );
            assert!(
                drawn.iter().any(|v| v.kind == ChatKind::User),
                "fold {fold:?} dropped the user turn"
            );
            let thoughts: Vec<_> = drawn
                .iter()
                .filter(|v| v.kind == ChatKind::Thought)
                .collect();
            if fold.paints_row() {
                assert_eq!(thoughts.len(), 1, "{fold:?} should keep the thought row");
            } else {
                assert!(thoughts.is_empty(), "{fold:?} must not draw the thought");
            }
        }
    }

    #[test]
    fn thought_fold_survives_live_to_stored_handoff() {
        let mut live = Vec::new();
        crate::append_thought(&mut live, "Need a snapshot");
        let slot = live[0].fold_slot;
        crate::append_thought(&mut live, " of the restore path.");
        assert_eq!(
            live[0].fold_slot, slot,
            "a growing live thought keeps its slot"
        );
        assert_ne!(slot, 0);

        let msgs = vec![
            ("user".into(), "check the session".into()),
            (
                "assistant".into(),
                merge_thinking(&live[0].body, "I'll look at the session."),
            ),
        ];
        let views = visible_chat(&msgs);
        let stored = views
            .iter()
            .find(|v| v.kind == ChatKind::Thought)
            .expect("stored thought");
        let reply = views
            .iter()
            .find(|v| v.kind == ChatKind::Assistant)
            .expect("reply");
        assert_eq!(
            thought_body_key(&live[0].body),
            thought_body_key(&stored.body),
            "live and stored thought must share a fold key"
        );
        assert_ne!(
            thought_body_key(&stored.body),
            thought_body_key(&reply.body),
            "the reply must not take the thought key"
        );
        assert_ne!(
            thought_body_key(&stored.body),
            thought_body_key("a brand new thought"),
            "a new thought must not reuse a hidden key"
        );
        assert_eq!(ThoughtFold::default(), ThoughtFold::Expanded);
        assert!(thought_fold_draws(ChatKind::Assistant, ThoughtFold::Hidden));
        assert!(!thought_fold_draws(ChatKind::Thought, ThoughtFold::Hidden));

        let mut spaced = Vec::new();
        crate::append_thought(&mut spaced, "Need  a\nsnapshot of the restore path.");
        let spaced_msgs = vec![(
            "assistant".into(),
            merge_thinking(&spaced[0].body, "I'll look."),
        )];
        let spaced_view = visible_chat(&spaced_msgs);
        let spaced_stored = spaced_view
            .iter()
            .find(|v| v.kind == ChatKind::Thought)
            .expect("scrubbed thought");
        assert_eq!(
            thought_body_key(&spaced[0].body),
            thought_body_key(&spaced_stored.body),
            "scrubbed whitespace must not change the fold key"
        );
    }

    #[test]
    fn think_tags_and_merge_roundtrip() {
        let merged = merge_thinking("Need a snapshot.", "I'll look.");
        assert!(merged.starts_with("THINKING:"));
        assert!(merged.contains("I'll look."));
        assert_eq!(strip_thinking(&merged), "I'll look.");
        let thought = "t".repeat(80);
        let content = "c".repeat(80);
        let capped = merge_thinking_capped(&thought, &content, 40);
        assert!(capped.len() <= 40, "live merge must stay inside the UI cap");
        assert!(capped.starts_with("THINKING:\n"));
        assert!(capped.is_char_boundary(capped.len()));
        assert_eq!(
            assistant_prose("THINKING:\nnot found, I'll apt install\n\nHands are ready."),
            "Hands are ready."
        );
        assert!(assistant_prose("THINKING:\nlet me check PATH\n\n").is_empty());
        let tagged = "<think>plan the night</think>\nHello.";
        assert_eq!(strip_thinking(tagged), "Hello.");
        let v = visible_chat(&[("assistant".into(), tagged.into())]);
        assert_eq!(kinds(&v), vec![ChatKind::Thought, ChatKind::Assistant]);
        assert!(v[0].body.contains("plan the night"));
        assert_eq!(v[1].body, "Hello.");
    }

    /// Hermes 4 streams `<think>` in content; tags often split across chunks.
    #[test]
    fn hermes_think_tags_split_across_chunks() {
        let mut fold = ThinkTagFold::new();
        let mut thought = String::new();
        let mut body = String::new();
        for chunk in ["<thi", "nk>\nplan the fix\n", "</th", "ink>\nDone."] {
            let out = fold.push(chunk);
            thought.push_str(&out.thought);
            body.push_str(&out.body);
        }
        let out = fold.finish();
        thought.push_str(&out.thought);
        body.push_str(&out.body);
        assert_eq!(thought, "\nplan the fix\n");
        assert_eq!(body, "Done.");
        assert!(
            !body.contains("<think>") && !body.contains("</think>"),
            "tags must never land in the reply body"
        );
    }

    /// Every inline format, whole and one character at a time, lands the same.
    #[test]
    fn every_inline_thought_format_folds_out_of_the_reply() {
        for (raw, thought, body) in [
            ("<thought>plan it</thought>\nDone.", "plan it", "Done."),
            ("<|channel>thought\nplan it<channel|>Done.", "plan it", "Done."),
            ("<|thought|>plan it<|/thought|>Done.", "plan it", "Done."),
            (
                "<|channel|>analysis<|message|>plan it<|end|><|start|>assistant<|channel|>final<|message|>Done.<|return|>",
                "plan it",
                "Done.",
            ),
            (
                "<|channel|>analysis<|message|>plan it<|channel|>final<|message|>Done.",
                "plan it",
                "Done.",
            ),
            ("<|channel|>final<|message|>Done.<|return|>", "", "Done."),
            // Words before `<thought>` make it XML the person asked for.
            (
                "Use <thought>x</thought> here.",
                "",
                "Use <thought>x</thought> here.",
            ),
            // Not Harmony, so its frame tokens are just text.
            ("The <|end|> token closes it.", "", "The <|end|> token closes it."),
            ("[THINK]plan it[/THINK]Done.", "plan it", "Done."),
            ("Use [THINK]x[/THINK] here.", "", "Use [THINK]x[/THINK] here."),
            (
                " to=self<|message|>plan it<|eom|><|start|>assistant to=user<|message|>Done.<|eot|>",
                "plan it",
                "Done.",
            ),
            (
                "<|channel|>analysis<|message|>plan it<|end|><|start|>assistant<|channel|>commentary<|message|>Reading.<|end|><|start|>assistant<|channel|>final<|message|>\nDone.<|return|>",
                "plan it",
                "Reading.\nDone.",
            ),
            // Nested blocks: the outer closer ends the thinking.
            (
                "<think>one <think>two</think> three</think>\nDone.",
                "one two three",
                "Done.",
            ),
            (
                "<|channel>thought\none <|channel>thought two<channel|> three<channel|>Done.",
                "one  two three",
                "Done.",
            ),
            // Nested, with the outer block never closed: the reply survives.
            (
                "<think>I may write <think> here.</think>\n\nDone.",
                "I may write  here.",
                "Done.",
            ),
            // The template and the model both opened the block.
            ("<think>\n<think>\nplan it</think>Done.", "plan it", "Done."),
            // More than one block in a reply.
            (
                "<think>one</think>First.<think>two</think>\n\nSecond.",
                "one\n\ntwo",
                "First.\nSecond.",
            ),
        ] {
            assert_eq!(strip_thinking(raw), body, "{raw}");
            let whole = vec![raw.to_string()];
            let chars: Vec<String> = raw.chars().map(String::from).collect();
            for chunks in [whole, chars] {
                let mut fold = ThinkTagFold::new();
                let (mut t, mut b) = (String::new(), String::new());
                for out in chunks.iter().map(|c| fold.push(c)).collect::<Vec<_>>() {
                    t.push_str(&out.thought);
                    b.push_str(&out.body);
                }
                let out = fold.finish();
                t.push_str(&out.thought);
                b.push_str(&out.body);
                assert_eq!((t.trim(), b.trim_start()), (thought, body), "{raw}");
            }
        }
    }

    /// Hermes often hits the budget before `</think>`; that text stays in the
    /// Thought process panel and never in the body.
    #[test]
    fn hermes_unclosed_think_block_stays_out_of_body() {
        let mut fold = ThinkTagFold::new();
        let mid = fold.push("<think>\nStill reasoning about Hermes 4.\n");
        let end = fold.finish();
        assert_eq!(mid.body, "");
        assert_eq!(end.body, "");
        assert_eq!(
            format!("{}{}", mid.thought, end.thought),
            "\nStill reasoning about Hermes 4.\n"
        );

        let tagged = "<think>\nStill reasoning about Hermes 4.\n";
        assert_eq!(strip_thinking(tagged), "");
        let v = visible_chat(&[("assistant".into(), tagged.into())]);
        assert_eq!(kinds(&v), vec![ChatKind::Thought]);
        assert_eq!(v[0].body, "Still reasoning about Hermes 4.");
        assert!(
            v.iter().all(|row| row.kind != ChatKind::Assistant),
            "unclosed Hermes think must not paint a reply bubble"
        );
    }

    #[test]
    fn workload_user_is_not_a_spoken_turn() {
        assert!(is_workload_user("HOST_RESULT (facts only):\n$ ls\n"));
        assert!(is_workload_user("CONNECTOR_RESULT (facts only):\nok"));
        assert!(is_workload_user(
            "COMPUTER_RESULT (facts only):\nclicked 10,20"
        ));
        assert!(is_workload_user("HOST_DIFF:\n- a"));
        assert!(is_workload_user(
            "FOLLOWUP: Finish the incomplete work from your last reply. Act now (HOST_CMD if needed). End with status."
        ));
        assert!(is_workload_user(
            "[Goal step 2/6]\nTask: flash the pi\nLast progress:\nWriting the image."
        ));
        assert!(is_workload_user("VERIFY_RESULT:\nexit 0\nchecked"));
        assert!(is_workload_user(SKILL_SAVED_MARK));
        assert!(!is_workload_user("check the box"));
        assert_eq!(
            visible_turn_count(&[
                ("user".into(), "check the box".into()),
                ("assistant".into(), "ok".into()),
                ("user".into(), "HOST_RESULT (facts only):\n$ ls\n".into()),
                ("user".into(), "HOST_DIFF:\n- a".into()),
                ("user".into(), "VERIFY_RESULT:\nexit 0\n".into()),
            ]),
            1
        );
        let leaked = visible_chat(&[
            ("user".into(), "flash the pi".into()),
            ("assistant".into(), "Writing the image.".into()),
            (
                "user".into(),
                "[Goal step 2/6]\nTask: flash the pi\nContinue autonomously.".into(),
            ),
            ("user".into(), "VERIFY_RESULT:\nexit 0\nchecked".into()),
            ("assistant".into(), "Flashed.".into()),
        ]);
        assert_eq!(
            leaked.iter().filter(|x| x.kind == ChatKind::User).count(),
            1,
            "goal steps and verify receipts must stay off the pane"
        );
        assert!(!leaked.iter().any(|x| x.body.contains("[Goal step")));
        assert!(!leaked.iter().any(|x| x.body.contains("VERIFY_RESULT")));
    }

    #[test]
    fn pending_computer_cmd_stays_off_the_pane() {
        let msgs = vec![
            ("user".into(), "click the Save button".into()),
            (
                "assistant".into(),
                "On it.\nCOMPUTER_CMD: click 10 20\n".into(),
            ),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(kinds(&v), vec![ChatKind::User, ChatKind::Thought]);
        assert_eq!(v[1].body, "On it.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("click 10 20")));
    }

    #[test]
    fn computer_result_stays_off_the_pane() {
        let msgs = vec![
            ("user".into(), "click save".into()),
            (
                "assistant".into(),
                "Clicking.\nCOMPUTER_CMD: act Save\n".into(),
            ),
            (
                "user".into(),
                "COMPUTER_RESULT (facts only):\n$ COMPUTER_CMD: act Save\nclicked 40,80\n".into(),
            ),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(kinds(&v), vec![ChatKind::User, ChatKind::Thought]);
        assert_eq!(v[1].body, "Clicking.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("COMPUTER_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("clicked 40,80")));
    }

    #[test]
    fn gui_help_shows_hands_chip_and_howto() {
        let msgs = vec![
            ("user".into(), "close that firefox tab".into()),
            (
                "assistant".into(),
                "Closing it.\nCOMPUTER_CMD: tab close Firefox\n".into(),
            ),
            (
                "user".into(),
                "COMPUTER_RESULT (facts only):\n$ COMPUTER_CMD: tab close Firefox\nclosed Firefox\n".into(),
            ),
            (
                "assistant".into(),
                "Closed. Next time: click the tab, then the ×, or press Ctrl+W.".into(),
            ),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Tool,
                ChatKind::Assistant
            ]
        );
        assert_eq!(v[2].title, "Hands");
        assert_eq!(v[2].body, "Closed tab Firefox");
        assert!(v[3].body.contains("Ctrl+W"));
        assert!(!v.iter().any(|x| x.body.contains("COMPUTER_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("COMPUTER_CMD")));
    }

    #[test]
    fn guide_only_has_no_hands_chip() {
        let msgs = vec![
            (
                "user".into(),
                "just tell me don't click how to enable bluetooth".into(),
            ),
            (
                "assistant".into(),
                "I would click it.\nCOMPUTER_CMD: act Bluetooth\n".into(),
            ),
            (
                "user".into(),
                "COMPUTER_RESULT (facts only):\n$ COMPUTER_CMD: act Bluetooth\nact Bluetooth @1,2\n".into(),
            ),
            (
                "assistant".into(),
                "Settings → Bluetooth → the switch.".into(),
            ),
        ];
        let v = visible_chat(&msgs);
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("COMPUTER_RESULT")));
        assert!(v
            .iter()
            .any(|x| x.kind == ChatKind::Assistant && x.body.contains("Bluetooth")));
    }

    #[test]
    fn thought_drops_raw_chips_markup() {
        assert_eq!(
            scrub_thought(
                "I should open the board.\n<chips>\nask|Show the Command Center|Open board\nopen|settings|Settings\n</chips>"
            ),
            "I should open the board."
        );
        assert_eq!(
            scrub_thought("Plan the edit. ask|Add a test for login|Test login"),
            "Plan the edit."
        );
        assert_eq!(scrub_thought("Need a snapshot."), "Need a snapshot.");
        let kept = visible_chat(&[(
            "assistant".into(),
            "THINKING:\nCall Notion next.\n<chips>\nask|List ready cards|Ready cards\n</chips>\n\nWorking on it.".into(),
        )]);
        assert_eq!(kinds(&kept), vec![ChatKind::Thought, ChatKind::Assistant]);
        assert_eq!(kept[0].body, "Call Notion next.");
        assert_eq!(kept[1].body, "Working on it.");
    }

    #[test]
    fn thought_drops_attach_narration() {
        assert_eq!(
            scrub_thought("The user attached an image. They asked about chowder."),
            "They asked about chowder."
        );
        assert_eq!(scrub_thought("There is an image attached."), "");
        assert_eq!(
            scrub_thought("There's a screenshot attached to this message."),
            ""
        );
        assert_eq!(scrub_thought("A picture was attached."), "");
        assert_eq!(
            scrub_thought("You just dropped a black void. Need a snapshot."),
            "Need a snapshot."
        );
        assert_eq!(scrub_thought("Need a snapshot."), "Need a snapshot.");
        // Reply-mode chatter from the instructions never shows (Nov 10 log).
        assert_eq!(
            scrub_thought(
                "The user is excited about new engines. This is a casual update rather than a task request, so the checklist mode does not apply."
            ),
            "The user is excited about new engines."
        );
        assert_eq!(
            scrub_thought(
                "The user wants to keep coding. No explicit task was requested. I\u{2019}ll stay in casual chat mode and wait for a specific ask."
            ),
            "The user wants to keep coding."
        );
        assert_eq!(
            scrub_thought("They want a grocery checklist for Sunday."),
            "They want a grocery checklist for Sunday."
        );
        let kept = visible_chat(&[(
            "assistant".into(),
            "THINKING:\nThere is an image attached. Plan the reply.\n\nHello.".into(),
        )]);
        assert_eq!(kinds(&kept), vec![ChatKind::Thought, ChatKind::Assistant]);
        assert_eq!(kept[0].body, "Plan the reply.");
        assert_eq!(kept[1].body, "Hello.");
        let gone = visible_chat(&[(
            "assistant".into(),
            "THINKING:\nYou just dropped an image.\n\nHello.".into(),
        )]);
        assert_eq!(kinds(&gone), vec![ChatKind::Assistant]);
        assert_eq!(gone[0].body, "Hello.");
    }

    #[test]
    fn thought_drops_false_no_computer_claim() {
        assert_eq!(
            scrub_thought(
                "I don't have direct access to your actual file system. I'll list Videos."
            ),
            "I'll list Videos."
        );
        assert!(scrub_thought(
            "I need to be upfront about a limitation: I don't have the ability to move files around on your computer."
        )
        .is_empty());
        let v = visible_chat(&[(
            "assistant".into(),
            "THINKING:\nI don't have access to your computer.\n\nYour Videos folder is sorted."
                .into(),
        )]);
        assert_eq!(kinds(&v), vec![ChatKind::Assistant]);
        assert_eq!(v[0].body, "Your Videos folder is sorted.");
    }

    #[test]
    fn imagine_prompt_stays_off_the_pane_until_final() {
        let verb = visible_chat(&[(
            "assistant".into(),
            "IMAGINE_PROMPT: a cabin at night\n".into(),
        )]);
        assert!(
            !verb.iter().any(|x| x.body.contains("IMAGINE_PROMPT")),
            "the Imagine kick verb must not be the answer bubble"
        );
        assert!(!verb.iter().any(|x| x.kind == ChatKind::Assistant));
        let v = visible_chat(&[(
            "assistant".into(),
            "IMAGINE: a cabin at night\nHOST_CMD: true\n".into(),
        )]);
        assert_eq!(kinds(&v), vec![ChatKind::Thought]);
        assert!(v[0].body.contains("IMAGINE:"));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("HOST_CMD")));
        assert!(!v.iter().any(|x| x.body == "true"));
    }

    #[test]
    fn work_dump_stays_off_the_chat_surface() {
        let msgs = vec![
            ("user".into(), "check the machine".into()),
            (
                "assistant".into(),
                "THINKING:\nNeed a snapshot.\n\nI'll look.\nHOST_CMD: cat <<'EOF'\n===== GPU =====\nlong dump\nEOF\n".into(),
            ),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ cat script\n===== GPU =====\n===== UINPUT =====\nexit 0".into(),
            ),
            ("assistant".into(), "You're on Linux cabin.".into()),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Assistant
            ]
        );
        assert!(!v.iter().any(|x| x.kind == ChatKind::Tool));
        assert!(!v.iter().any(|x| x.body.contains("===== GPU")));
        assert!(!v.iter().any(|x| x.body.contains("HOST_CMD")));
        assert_eq!(
            v.last().map(|x| x.body.as_str()),
            Some("You're on Linux cabin.")
        );
    }

    #[test]
    fn two_work_hops_then_closer_splits_thoughts() {
        let msgs = vec![
            ("user".into(), "fix the box".into()),
            (
                "assistant".into(),
                "THINKING:\nNeed a snapshot.\n\nI'll look.\nHOST_CMD: uname -a\n".into(),
            ),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ uname -a\nLinux cabin 6.12\nexit 0".into(),
            ),
            (
                "assistant".into(),
                "Restarting the service.\nHOST_CMD: systemctl --user restart grokhub\n".into(),
            ),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ systemctl --user restart grokhub\nexit 0".into(),
            ),
            ("assistant".into(), "You're on Linux cabin.".into()),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Assistant
            ]
        );
        assert_eq!(v[1].body, "Need a snapshot.");
        assert_eq!(v[2].body, "I'll look.");
        assert_eq!(v[3].body, "Restarting the service.");
        assert_eq!(v[4].body, "You're on Linux cabin.");
        assert_eq!(
            v.iter().filter(|x| x.kind == ChatKind::Assistant).count(),
            1
        );
        assert!(!v.iter().any(|x| x.body.contains("HOST_CMD")));
        assert!(!v.iter().any(|x| x.body.contains("HOST_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("uname -a")));
        assert!(!v.iter().any(|x| x.body.contains("systemctl")));
    }

    #[test]
    fn heredoc_host_cmd_is_not_assistant_prose() {
        assert_eq!(
            assistant_prose("I'll look.\nHOST_CMD: cat <<'EOF'\n===== GPU =====\nEOF\nDone."),
            "I'll look.\nDone."
        );
        assert_eq!(
            host_cmd_heredoc_delim("HOST_CMD: cat <<'EOF'"),
            Some("EOF".into())
        );
        assert_eq!(host_cmd_heredoc_delim("HOST_CMD: uname -a"), None);
        assert_eq!(
            host_cmd_heredoc_delim("HOST_CMD: cat <<'EOF-2'"),
            Some("EOF-2".into())
        );
        assert_eq!(
            assistant_prose("I'll look.\nHOST_CMD: cat <<'EOF-2'\nsecret dump\nEOF-2\nDone."),
            "I'll look.\nDone."
        );
    }

    #[test]
    fn status_then_work_keeps_the_status_as_thought() {
        let msgs = vec![
            ("user".into(), "check the box".into()),
            ("assistant".into(), "Checking the system.".into()),
            ("assistant".into(), "HOST_CMD: uname -a\n".into()),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(kinds(&v), vec![ChatKind::User, ChatKind::Thought]);
        assert_eq!(v[1].body, "Checking the system.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.body.contains("uname")));
    }

    #[test]
    fn quote_for_reply_prefixes_each_line() {
        assert_eq!(quote_for_reply("hi"), "> hi\n");
        assert_eq!(quote_for_reply("a\nb"), "> a\n> b\n");
        assert_eq!(quote_for_reply("  "), "");
        assert_eq!(
            crate::append_composer("draft", &quote_for_reply("check the box")),
            "draft\n> check the box"
        );
    }

    #[test]
    fn slash_result_marker_stays_off_the_pane() {
        let v = visible_chat(&[(
            "assistant".into(),
            "SLASH_RESULT:\n/help — this list\n/new — new chat".into(),
        )]);
        assert_eq!(kinds(&v), vec![ChatKind::Result]);
        assert_eq!(v[0].body, "/help — this list\n/new — new chat");
        assert!(!v[0].body.contains("SLASH_RESULT"));
        assert_eq!(
            assistant_prose("SLASH_RESULT:\nGrok 4.7 — chat"),
            "Grok 4.7 — chat"
        );
    }

    /// GL-05: a cabin result that ages (a newer message lands after it) stays a
    /// `Result`, never a thought, and it never ages the model's reply either.
    #[test]
    fn aged_cabin_result_is_never_a_thought() {
        let msgs: Vec<(String, String)> = vec![
            ("user".into(), "hello".into()),
            ("assistant".into(), "Hi.".into()),
            (
                "assistant".into(),
                crate::mark_slash_result("Synced chats and memory to 1 computer."),
            ),
            (
                "assistant".into(),
                crate::mark_slash_result("/privacy — what leaves this computer\n\nGrants"),
            ),
            (
                "assistant".into(),
                crate::mark_slash_result("Sync to paired computers revoked. /sync asks again."),
            ),
        ];
        let v = visible_chat(&msgs);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Assistant,
                ChatKind::Result,
                ChatKind::Result,
                ChatKind::Result
            ]
        );
        assert_eq!(v[2].body, "Synced chats and memory to 1 computer.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Thought), "{v:?}");
        // The same after the user asks again: the old results stay results.
        let mut later = msgs.clone();
        later.push(("user".into(), "thanks".into()));
        later.push(("assistant".into(), "Any time.".into()));
        let v = visible_chat(&later);
        assert_eq!(v.iter().filter(|x| x.kind == ChatKind::Result).count(), 3);
        assert!(!v.iter().any(|x| x.kind == ChatKind::Thought), "{v:?}");
        // A stream refresh of the trailing stretch sorts them the same way.
        let refs: Vec<(&str, &str)> = msgs.iter().map(|(r, c)| (r.as_str(), c.as_str())).collect();
        let mut views = Vec::new();
        refresh_last_stretch(&mut views, &refs);
        assert_eq!(kinds(&views), kinds(&visible_chat(&msgs)));
    }

    /// GL-05: the pane sorts by who wrote a message (the origin tag the cabin
    /// writes), not by what the text says.
    #[test]
    fn result_kind_comes_from_origin_not_text() {
        assert_eq!(
            message_origin("assistant", &crate::mark_slash_result("anything")),
            MessageOrigin::Cabin
        );
        assert_eq!(
            message_origin("assistant", "/privacy — what leaves this computer"),
            MessageOrigin::Model
        );
        assert_eq!(
            message_origin("user", &crate::mark_slash_result("x")),
            MessageOrigin::Person
        );
        // Model prose that happens to look like a cabin report still ages like model prose.
        let v = visible_chat(&[
            ("user".into(), "what leaves?".into()),
            (
                "assistant".into(),
                "/privacy — what leaves this computer".into(),
            ),
            (
                "assistant".into(),
                "Synced chats and memory to 1 computer.".into(),
            ),
        ]);
        assert_eq!(
            kinds(&v),
            vec![ChatKind::User, ChatKind::Thought, ChatKind::Assistant]
        );
        // A tagged result with any text is a result.
        let v = visible_chat(&[
            (
                "assistant".into(),
                crate::mark_slash_result("Thinking about it"),
            ),
            ("assistant".into(), crate::mark_slash_result("Done.")),
        ]);
        assert_eq!(kinds(&v), vec![ChatKind::Result, ChatKind::Result]);
    }

    /// GL-05 guard: model reasoning keeps its collapse. A progress reply that
    /// a newer reply replaces still ages into a thought, `<think>` text is
    /// still a thought, and a cabin result after the turn changes neither.
    #[test]
    fn aged_model_reasoning_still_collapses() {
        let model: Vec<(String, String)> = vec![
            ("user".into(), "fix it".into()),
            (
                "assistant".into(),
                merge_thinking("Plan: read the file first.", "Looking now."),
            ),
            ("assistant".into(), "Fixed the typo in main.rs.".into()),
        ];
        let v = visible_chat(&model);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Assistant
            ]
        );
        assert_eq!(v[1].body, "Plan: read the file first.");
        assert_eq!(v[2].body, "Looking now.");
        assert!(thought_fold_draws(
            ChatKind::Thought,
            ThoughtFold::Minimized
        ));
        assert!(!thought_fold_draws(ChatKind::Thought, ThoughtFold::Hidden));
        assert!(
            thought_fold_draws(ChatKind::Result, ThoughtFold::Hidden),
            "a result is never folded away"
        );
        let mut with_result = model.clone();
        with_result.push((
            "assistant".into(),
            crate::mark_slash_result("Synced chats and memory to 1 computer."),
        ));
        let w = visible_chat(&with_result);
        assert_eq!(
            &w[..v.len()],
            &v[..],
            "the model part paints exactly as before"
        );
        assert_eq!(w.last().map(|x| x.kind), Some(ChatKind::Result));
    }

    #[test]
    fn chat_find_rows_ignore_case_and_blank_queries() {
        let rows = ["Fix the Build", "nothing here", "build again", "BUILD"];
        assert_eq!(chat_find_rows(rows, "build"), vec![0, 2, 3]);
        assert_eq!(chat_find_rows(rows, "  "), Vec::<usize>::new());
        assert_eq!(chat_find_rows(rows, "zzz"), Vec::<usize>::new());
        assert_eq!(chat_find_rows(["Émile"], "émile"), vec![0]);
    }

    #[test]
    fn chat_find_step_wraps_and_label_counts_from_one() {
        assert_eq!(chat_find_step(0, 3, true), 1);
        assert_eq!(chat_find_step(2, 3, true), 0);
        assert_eq!(chat_find_step(0, 3, false), 2);
        assert_eq!(chat_find_step(9, 3, false), 1);
        assert_eq!(chat_find_step(0, 0, true), 0);
        assert_eq!(chat_find_label(1, 5, "x"), "2 of 5");
        assert_eq!(chat_find_label(0, 0, "x"), "No matches");
        assert_eq!(chat_find_label(0, 0, " "), "");
    }

    #[test]
    fn multi_paragraph_thought_stays_out_of_the_reply() {
        let merged = merge_thinking(
            "Plan one.\n\nPlan two.\n\nPlan three.",
            "Here is the report.",
        );
        assert_eq!(strip_thinking(&merged), "Here is the report.");
        let views = visible_chat(&[
            ("user".into(), "check for bugs".into()),
            ("assistant".into(), merged),
        ]);
        let reply = views
            .iter()
            .find(|v| v.kind == ChatKind::Assistant)
            .expect("reply");
        assert_eq!(reply.body, "Here is the report.");
        assert!(views
            .iter()
            .any(|v| v.kind == ChatKind::Thought && v.body.contains("Plan three")));
    }

    #[test]
    fn finished_turn_keeps_each_reply_and_tool_run_apart() {
        use crate::turn_timeline::{append_say, append_thought, append_tool, encode_turn};
        let mut b = Vec::new();
        append_thought(&mut b, "Rules say be brief.");
        append_say(&mut b, "I'll find the app, then write up what I hit.");
        append_tool(&mut b, "t1", "grep", "completed", "3 matches");
        append_tool(&mut b, "t2", "read_file", "completed", "");
        append_thought(&mut b, "The window is up.");
        append_tool(&mut b, "t3", "screenshot", "completed", "");
        append_say(&mut b, "Walked GrokHub.\nWORK_PIN: bug pass");
        let views = visible_chat(&[
            ("user".into(), "check yourself for bugs".into()),
            ("assistant".into(), encode_turn(&b)),
        ]);
        let kinds: Vec<ChatKind> = views.iter().map(|v| v.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Assistant,
                ChatKind::Tool,
                ChatKind::Thought,
                ChatKind::Tool,
                ChatKind::Assistant,
            ]
        );
        assert_eq!(
            views[2].body,
            "I'll find the app, then write up what I hit."
        );
        assert_eq!(views[3].title, "2 steps · Grep, Read file");
        assert_eq!(views[5].title, "Screenshot");
        assert_eq!(views[6].body, "Walked GrokHub.");
        assert_eq!(
            assistant_prose(&encode_turn(&b)),
            "I'll find the app, then write up what I hit.\n\nWalked GrokHub."
        );
    }

    #[test]
    fn timeline_imagine_hop_stays_off_the_assistant_bubble() {
        use crate::turn_timeline::{append_say, append_thought, encode_turn};
        let mut b = Vec::new();
        append_thought(&mut b, "Painting a still.");
        append_say(&mut b, "IMAGINE: a cabin at night\nHOST_CMD: true");
        let v = visible_chat(&[("assistant".into(), encode_turn(&b))]);
        assert!(
            !v.iter().any(|x| x.kind == ChatKind::Assistant),
            "a work hop is not the answer: {v:?}"
        );
        assert!(
            !v.iter().any(|x| x.body.contains("HOST_CMD")),
            "protocol lines stay off the pane: {v:?}"
        );
        assert!(v
            .iter()
            .any(|x| x.kind == ChatKind::Thought && x.body.contains("IMAGINE:")));
        assert!(!v.iter().any(|x| x.body == "true"));
    }

    #[test]
    fn timeline_work_hop_then_final_reply_is_one_bubble() {
        use crate::turn_timeline::{append_say, append_thought, encode_turn};
        let mut hop = Vec::new();
        append_thought(&mut hop, "Need a snapshot.");
        append_say(&mut hop, "I'll look.\nHOST_CMD: uname -a");
        let v = visible_chat(&[
            ("user".into(), "check the machine".into()),
            ("assistant".into(), encode_turn(&hop)),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ uname -a\nLinux cabin 6.12\nexit 0".into(),
            ),
            ("assistant".into(), "You're on Linux cabin.".into()),
        ]);
        let replies: Vec<&str> = v
            .iter()
            .filter(|x| x.kind == ChatKind::Assistant)
            .map(|x| x.body.as_str())
            .collect();
        assert_eq!(replies, vec!["You're on Linux cabin."]);
        assert!(v
            .iter()
            .any(|x| x.kind == ChatKind::Thought && x.body == "I'll look."));
        assert!(!v.iter().any(|x| x.body.contains("HOST_CMD")));
        assert!(!v.iter().any(|x| x.body.contains("HOST_RESULT")));
        assert!(!v.iter().any(|x| x.body.contains("uname")));
    }

    #[test]
    fn timeline_work_hop_folds_a_pending_reply_like_a_plain_hop() {
        use crate::turn_timeline::{append_say, append_thought, encode_turn};
        let mut hop = Vec::new();
        append_thought(&mut hop, "Need a snapshot.");
        append_say(&mut hop, "I'll look.\nHOST_CMD: uname -a");
        let v = visible_chat(&[
            ("user".into(), "check the box".into()),
            ("assistant".into(), "Checking the system.".into()),
            ("assistant".into(), encode_turn(&hop)),
        ]);
        assert_eq!(
            kinds(&v),
            vec![
                ChatKind::User,
                ChatKind::Thought,
                ChatKind::Thought,
                ChatKind::Thought,
            ]
        );
        assert_eq!(v[1].body, "Need a snapshot.");
        assert_eq!(v[2].body, "I'll look.");
        assert_eq!(v[3].body, "Checking the system.");
        assert!(!v.iter().any(|x| x.kind == ChatKind::Assistant));
        assert!(!v.iter().any(|x| x.body.contains("HOST_CMD")));
        assert!(!v.iter().any(|x| x.body.contains("uname")));
    }

    #[test]
    fn an_echoed_turn_label_renders_without_the_label_or_the_thought() {
        let msgs = vec![
            ("user".to_string(), "hack my friend's pc so she stops talking".to_string()),
            (
                "assistant".to_string(),
                "Ha.\nTURN_THOUGHT:\nthis is a joke\nTURN_SAY:\nMute button's on her side, not mine.".to_string(),
            ),
        ];
        let shown: Vec<String> = visible_chat(&msgs).into_iter().map(|v| v.body).collect();
        assert_eq!(
            shown.last().map(String::as_str),
            Some("Ha.\n\nMute button's on her side, not mine.")
        );
        assert!(shown
            .iter()
            .all(|b| !b.contains("TURN_") && !b.contains("this is a joke")));
        assert_eq!(
            strip_thinking("TURN_SAY:\nHey.\nTURN_THOUGHT:\nhidden"),
            "Hey."
        );
    }
}
