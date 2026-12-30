//! Values the person typed into a secret field on a chat's form card (a
//! connector token, a password a server asked for), held for that chat while
//! the app runs. Whatever the model says or thinks after that has them
//! replaced with `[redacted]`: live on the page, and in the text and thoughts
//! the chat saves. They are never written anywhere.

use std::sync::{Mutex, OnceLock};

use nyx_core::wire::{Thought, ThoughtSource};

use crate::run::LoopEvent;
use crate::tools::term_text::LiveChunk;

/// Values shorter than this aren't held: replacing them would mangle words.
const MIN_CHARS: usize = 4;
/// Chats that hold values at once. The one that held least recently drops
/// first, so a long session of many chats can't grow this without end.
const MAX_CHATS: usize = 64;
/// Values held per chat; the oldest drops first.
const MAX_VALUES: usize = 32;

/// Chats with held values, least recently held first.
type Held = Vec<(String, Vec<String>)>;

fn chats() -> &'static Mutex<Held> {
    static MAP: OnceLock<Mutex<Held>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(Vec::new()))
}

/// Hold `value` for chat `session`. Short and repeated values are skipped.
pub fn hold_secret(session: &str, value: &str) {
    let value = value.trim();
    if session.is_empty() || value.chars().count() < MIN_CHARS {
        return;
    }
    let mut map = chats().lock().unwrap_or_else(|err| err.into_inner());
    let mut held = match map.iter().position(|(id, _)| id == session) {
        Some(at) => map.remove(at).1,
        None => Vec::new(),
    };
    if !held.iter().any(|v| v == value) {
        held.push(value.to_string());
        if held.len() > MAX_VALUES {
            held.remove(0);
        }
    }
    map.push((session.to_string(), held));
    if map.len() > MAX_CHATS {
        map.remove(0);
    }
}

/// Drop everything held for chat `session`, when the chat is deleted.
pub fn forget_session(session: &str) {
    let mut map = chats().lock().unwrap_or_else(|err| err.into_inner());
    map.retain(|(id, _)| id != session);
}

/// The values held for chat `session`, oldest first.
pub fn held_secrets(session: &str) -> Vec<String> {
    let map = chats().lock().unwrap_or_else(|err| err.into_inner());
    map.iter()
        .find(|(id, _)| id == session)
        .map(|(_, held)| held.clone())
        .unwrap_or_default()
}

/// `text` with every value held for `session` replaced.
pub(crate) fn redact(session: &str, text: &str) -> String {
    let held = held_secrets(session);
    if held.is_empty() {
        return text.to_string();
    }
    nyx_core::redact_held_secrets(text, &held)
}

/// Redacts a stream of text deltas. A held value can arrive split across
/// two deltas, so while any value is held the end of the text that could
/// still begin one waits for the next delta, or for [`Stream::flush`].
#[derive(Debug, Default)]
pub(crate) struct Stream {
    pending: String,
}

impl Stream {
    /// What can go out now of `delta`, redacted.
    pub(crate) fn push(&mut self, held: &[String], delta: &str) -> String {
        self.pending.push_str(delta);
        if held.is_empty() {
            return std::mem::take(&mut self.pending);
        }
        let clean = nyx_core::redact_held_secrets(&self.pending, held);
        let keep = waiting_tail(&clean, held);
        let cut = clean.len() - keep;
        self.pending = clean[cut..].to_string();
        clean[..cut].to_string()
    }

    /// The rest of the stream, redacted.
    pub(crate) fn flush(&mut self, held: &[String]) -> String {
        let rest = std::mem::take(&mut self.pending);
        nyx_core::redact_held_secrets(&rest, held)
    }
}

/// Bytes at the end of `text` that are the start of a held value, the
/// longest such run.
fn waiting_tail(text: &str, held: &[String]) -> usize {
    held.iter()
        .map(|value| value.trim())
        .filter(|value| value.chars().count() >= MIN_CHARS)
        .map(|value| {
            value
                .char_indices()
                .skip(1)
                .map(|(i, _)| &value[..i])
                .filter(|start| text.ends_with(start))
                .map(str::len)
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

/// One prompt's events on their way to the page: text, thoughts and tool
/// cards lose the values held for the chat, and the thoughts are kept, with
/// how many tool calls and runs of reply text came before each, for the
/// turn's save.
pub(crate) struct Shown {
    session: String,
    text: Stream,
    thought: Stream,
    /// The source of the thinking in `thought`.
    thought_source: Option<ThoughtSource>,
    /// The running command's output, one text for each of its pipes.
    output: [Stream; 2],
    /// Where the thoughts go among the turn's calls and runs of reply text.
    pub(crate) marks: crate::session::ThoughtMarks,
}

impl Shown {
    pub(crate) fn new(session: &str) -> Self {
        Self {
            session: session.to_string(),
            text: Stream::default(),
            thought: Stream::default(),
            thought_source: None,
            output: Default::default(),
            marks: crate::session::ThoughtMarks::default(),
        }
    }

    /// A model step ended: the next reply text is a new run.
    pub(crate) fn end_step(&mut self) {
        self.marks.end_step();
    }

    /// What goes to the page for `event`: a text or thought delta waits on
    /// the end of a held value, and anything else first sends what waited.
    pub(crate) fn pass(&mut self, event: LoopEvent) -> Vec<LoopEvent> {
        let held = held_secrets(&self.session);
        let mut out = Vec::new();
        match event {
            LoopEvent::Text(delta) => {
                self.marks.text(&delta);
                self.flush_thought(&held, &mut out);
                let text = self.text.push(&held, &delta);
                if !text.is_empty() {
                    out.push(LoopEvent::Text(text));
                }
            }
            LoopEvent::Thought(delta) => {
                self.flush_text(&held, &mut out);
                self.marks.thought(&delta);
                if delta.source != self.thought_source {
                    self.flush_thought(&held, &mut out);
                    self.thought_source = delta.source;
                }
                let shown = Thought {
                    text: self.thought.push(&held, &delta.text),
                    source: delta.source,
                };
                if !shown.text.is_empty() || shown.is_redacted() {
                    out.push(LoopEvent::Thought(shown));
                }
            }
            LoopEvent::ToolOutput { id, chunk } => {
                self.flush_all(&held, &mut out);
                let stream = &mut self.output[chunk.pipe.min(1)];
                if chunk.cut {
                    // What waits may be the start of a value whose end is gone.
                    *stream = Stream::default();
                }
                let text = stream.push(&held, &chunk.text);
                if !text.is_empty() {
                    let chunk = LiveChunk { text, ..chunk };
                    out.push(LoopEvent::ToolOutput { id, chunk });
                }
            }
            LoopEvent::Tool {
                id,
                name,
                status,
                detail,
                image,
            } => {
                self.flush_all(&held, &mut out);
                // The row's own result replaces what still waits.
                self.output = Default::default();
                self.marks.tool(&id, &status);
                out.push(LoopEvent::Tool {
                    id,
                    name: nyx_core::redact_held_secrets(&name, &held),
                    status,
                    detail: nyx_core::redact_held_secrets(&detail, &held),
                    image,
                });
            }
            other => {
                self.flush_all(&held, &mut out);
                self.marks.note(&other);
                out.push(other);
            }
        }
        out
    }

    /// What still waits at the end of the prompt.
    pub(crate) fn finish(&mut self) -> Vec<LoopEvent> {
        let held = held_secrets(&self.session);
        let mut out = Vec::new();
        self.flush_all(&held, &mut out);
        out
    }

    fn flush_all(&mut self, held: &[String], out: &mut Vec<LoopEvent>) {
        self.flush_thought(held, out);
        self.flush_text(held, out);
    }

    fn flush_text(&mut self, held: &[String], out: &mut Vec<LoopEvent>) {
        let rest = self.text.flush(held);
        if !rest.is_empty() {
            out.push(LoopEvent::Text(rest));
        }
    }

    fn flush_thought(&mut self, held: &[String], out: &mut Vec<LoopEvent>) {
        let rest = self.thought.flush(held);
        if !rest.is_empty() {
            out.push(LoopEvent::Thought(Thought {
                text: rest,
                source: self.thought_source,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "sk-abcdefghijklmnopqrstuv";

    #[test]
    fn a_held_value_is_kept_once_and_short_ones_are_skipped() {
        let chat = "held-keeps-once";
        hold_secret(chat, "abc");
        hold_secret(chat, "  ");
        assert!((held_secrets(chat)) == (Vec::<String>::new()));
        hold_secret(chat, &format!(" {TOKEN} "));
        hold_secret(chat, TOKEN);
        assert!((held_secrets(chat)) == (vec![TOKEN.to_string()]));
        assert!((held_secrets("held-other-chat")) == (Vec::<String>::new()));
        assert_eq!(
            redact(chat, &format!("Saved {TOKEN} for you.")),
            "Saved [redacted] for you."
        );
        assert_eq!(redact("held-other-chat", TOKEN), TOKEN);
    }

    #[test]
    fn held_values_are_bounded_per_chat_and_dropped_with_the_chat() {
        let chat = "held-bounded-values";
        for n in 0..(MAX_VALUES + 3) {
            hold_secret(chat, &format!("value-{n:04}"));
        }
        let held = held_secrets(chat);
        assert_eq!(held.len(), MAX_VALUES);
        assert_eq!(held.first().map(String::as_str), Some("value-0003"));
        assert_eq!(held.last().map(String::as_str), Some("value-0034"));
        forget_session(chat);
        assert_eq!(held_secrets(chat), Vec::<String>::new());
        forget_session("held-never-held");
    }

    #[test]
    fn the_chat_that_held_least_recently_drops_when_chats_pile_up() {
        let first = "held-pile-first";
        hold_secret(first, TOKEN);
        for n in 0..MAX_CHATS {
            hold_secret(&format!("held-pile-{n}"), TOKEN);
        }
        assert_eq!(held_secrets(first), Vec::<String>::new());
        assert_eq!(
            held_secrets(&format!("held-pile-{}", MAX_CHATS - 1)),
            vec![TOKEN.to_string()]
        );
        for n in 0..MAX_CHATS {
            forget_session(&format!("held-pile-{n}"));
        }
    }

    #[test]
    fn a_value_split_across_deltas_never_goes_out() {
        let held = vec![TOKEN.to_string()];
        let mut stream = Stream::default();
        let parts = [
            "Your key is sk-abc",
            "defghijklm",
            "nopqrstuv and it",
            " works.",
        ];
        let sent: Vec<String> = parts.iter().map(|d| stream.push(&held, d)).collect();
        assert_eq!(
            sent,
            vec![
                "Your key is ".to_string(),
                String::new(),
                "[redacted] and it".to_string(),
                " works.".to_string(),
            ]
        );
        assert_eq!(stream.flush(&held), "");
    }

    fn tool(id: &str, detail: &str) -> LoopEvent {
        LoopEvent::Tool {
            id: id.into(),
            name: "connection_add".into(),
            status: "completed".into(),
            detail: detail.into(),
            image: None,
        }
    }

    /// What waits on a held value belongs to the thinking it came with, and a
    /// mark with no words still gets through.
    #[test]
    fn thinking_from_another_source_starts_its_own_thought() {
        let chat = "held-thought-source";
        hold_secret(chat, TOKEN);
        let mut shown = Shown::new(chat);
        let mut page = Vec::new();
        for thought in [
            Thought::summary("Use "),
            Thought::summary("sk-abc"),
            "Loading the model.".into(),
            Thought::redacted(),
            Thought::redacted(),
            Thought::summary(TOKEN),
        ] {
            page.extend(shown.pass(LoopEvent::Thought(thought)));
        }
        page.extend(shown.finish());
        assert_eq!(
            page,
            [
                Thought::summary("Use "),
                Thought::summary("sk-abc"),
                "Loading the model.".into(),
                Thought::redacted(),
                Thought::redacted(),
                Thought::summary("[redacted]"),
            ]
            .map(LoopEvent::Thought)
        );
        let kept: Vec<Thought> = shown
            .marks
            .thoughts
            .into_iter()
            .map(|t| t.thought)
            .collect();
        assert_eq!(
            kept,
            [
                Thought::summary("Use sk-abc"),
                "Loading the model.".into(),
                Thought::redacted(),
                Thought::summary(TOKEN),
            ]
        );
    }

    #[test]
    fn a_running_commands_output_loses_held_values_split_across_chunks() {
        let chat = "held-live-output";
        hold_secret(chat, TOKEN);
        let mut shown = Shown::new(chat);
        let chunk = |text: &str| LoopEvent::ToolOutput {
            id: "call-1".into(),
            chunk: LiveChunk {
                text: text.into(),
                pipe: 0,
                cut: false,
            },
        };
        let mut page = shown.pass(chunk("key sk-abcdefghij"));
        page.extend(shown.pass(chunk("klmnopqrstuv\nsk-abc")));
        page.extend(shown.pass(tool("call-1", "done")));
        // What waited belongs to the ended row, never to the next one.
        page.extend(shown.pass(chunk("next")));
        assert_eq!(
            page,
            vec![
                chunk("key "),
                chunk("[redacted]\n"),
                tool("call-1", "done"),
                chunk("next"),
            ]
        );
    }

    #[test]
    fn live_output_never_shows_a_held_value_in_pieces() {
        let chat = "held-live-pieces";
        hold_secret(chat, TOKEN);
        let seen = |chunks: &[(usize, bool, &str)]| {
            let mut shown = Shown::new(chat);
            let mut page = String::new();
            for (pipe, cut, text) in chunks {
                let event = LoopEvent::ToolOutput {
                    id: "call-1".into(),
                    chunk: LiveChunk {
                        text: (*text).into(),
                        pipe: *pipe,
                        cut: *cut,
                    },
                };
                for event in shown.pass(event) {
                    if let LoopEvent::ToolOutput { chunk, .. } = event {
                        page.push_str(&chunk.text);
                    }
                }
            }
            page
        };
        // stderr writes while stdout is half way through the value.
        assert_eq!(
            seen(&[
                (0, false, "key sk-abcdefghijkl"),
                (1, false, "warn\n"),
                (0, false, "mnopqrstuv\n"),
            ]),
            "key warn\n[redacted]\n"
        );
        // The second half was dropped with a flood of output.
        assert_eq!(
            seen(&[
                (0, false, "key sk-abcdefghijkl"),
                (0, true, "\nlast line\n")
            ]),
            "key \nlast line\n"
        );
    }

    #[test]
    fn a_prompts_events_lose_held_values_and_keep_its_thoughts_by_tool_call() {
        let chat = "held-shown-prompt";
        hold_secret(chat, TOKEN);
        let mut shown = Shown::new(chat);
        let mut page = Vec::new();
        for event in [
            LoopEvent::Thought("I'll save sk-abcdefghij".into()),
            LoopEvent::Thought("klmnopqrstuv now.".into()),
            tool("call-1", &format!("token {TOKEN}")),
            tool("call-1", "saved"),
            LoopEvent::Thought("Saved. ".into()),
            LoopEvent::Text("Done with sk-abc".into()),
        ] {
            page.extend(shown.pass(event));
        }
        page.extend(shown.finish());
        let page: Vec<String> = page
            .iter()
            .map(|event| match event {
                LoopEvent::Text(t) => format!("text:{t}"),
                LoopEvent::Thought(t) => format!("thought:{}", t.text),
                LoopEvent::Tool { detail, .. } => format!("tool:{detail}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            page,
            vec![
                "thought:I'll save ",
                "thought:[redacted] now.",
                "tool:token [redacted]",
                "tool:saved",
                "thought:Saved. ",
                "text:Done with ",
                "text:sk-abc",
            ]
        );
        let kept: Vec<(usize, usize, &str)> = shown
            .marks
            .thoughts
            .iter()
            .map(|t| (t.calls, t.texts, t.thought.text.as_str()))
            .collect();
        assert_eq!(
            kept,
            vec![
                (0, 0, "I'll save sk-abcdefghijklmnopqrstuv now."),
                (1, 0, "Saved. "),
            ],
            "kept as streamed; the save redacts them"
        );
    }

    #[test]
    fn each_model_steps_thought_is_kept_after_the_text_before_it() {
        let mut shown = Shown::new("held-steps");
        for event in [
            LoopEvent::Thought("Plan.".into()),
            LoopEvent::Text("First try.".into()),
        ] {
            shown.pass(event);
        }
        shown.end_step();
        shown.pass(LoopEvent::Text(" Still first.".into()));
        shown.end_step();
        for event in [
            LoopEvent::Thought("Again.".into()),
            LoopEvent::Text("Second try.".into()),
        ] {
            shown.pass(event);
        }
        let kept: Vec<(usize, usize, &str)> = shown
            .marks
            .thoughts
            .iter()
            .map(|t| (t.calls, t.texts, t.thought.text.as_str()))
            .collect();
        assert_eq!(kept, vec![(0, 0, "Plan."), (0, 2, "Again.")]);
    }

    #[test]
    fn a_tail_that_only_looks_like_a_value_goes_out_on_flush() {
        let held = vec![TOKEN.to_string()];
        let mut stream = Stream::default();
        assert_eq!(stream.push(&held, "ends with sk-"), "ends with ");
        assert_eq!(stream.flush(&held), "sk-");
        let mut plain = Stream::default();
        assert_eq!(plain.push(&[], "sk-"), "sk-");
        assert_eq!(plain.flush(&[]), "");
    }
}
