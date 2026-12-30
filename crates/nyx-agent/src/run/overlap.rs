//! Reconcile a retried stream against text the chat already showed.

/// Holds the prefix already on screen and emits only what this attempt adds.
pub(super) struct OverlapSuppressor {
    prefix: String,
    prefix_chars: usize,
    mode: Mode,
    /// New attempt text that does not share the resume prefix.
    diverged: bool,
    /// True once a rewrite dropped the draft already on screen.
    emitted_drop: bool,
    /// True when a non-overlapping feed is a genuine continuation (append).
    continuing: bool,
    attempt: String,
    emitted_suffix_chars: usize,
    /// Characters of a non-overlapping continuation already emitted.
    emitted_cont_chars: usize,
}

#[derive(Clone, Copy)]
enum Mode {
    /// Cut-off / truncated resume: keep partial; drop only on a full rewrite.
    Resume,
    /// Later step that may repeat the prior answer: never drop the prior bubble.
    RepeatPrior,
}

/// What one visible chunk should do to the chat.
pub(super) struct OverlapOut {
    pub drop_draft: bool,
    pub emit: String,
}

impl OverlapSuppressor {
    /// Resume a cut-off reply. A full rewrite drops the draft; a genuine
    /// continuation (handoff: do not repeat what was already said) appends.
    pub(super) fn resume(prefix: String) -> Self {
        Self::new(prefix, Mode::Resume)
    }

    /// A later step repeating the previous assistant text: keep that text,
    /// and if this step diverges emit the new answer without dropping it.
    pub(super) fn repeat_prior(prefix: String) -> Self {
        Self::new(prefix, Mode::RepeatPrior)
    }

    fn new(prefix: String, mode: Mode) -> Self {
        let prefix_chars = prefix.chars().count();
        Self {
            prefix,
            prefix_chars,
            mode,
            diverged: false,
            emitted_drop: false,
            continuing: false,
            attempt: String::new(),
            emitted_suffix_chars: 0,
            emitted_cont_chars: 0,
        }
    }

    pub(super) fn feed(&mut self, chunk: &str) -> OverlapOut {
        if chunk.is_empty() {
            return OverlapOut {
                drop_draft: false,
                emit: String::new(),
            };
        }
        self.attempt.push_str(chunk);
        if self.diverged {
            if self.emitted_drop {
                return OverlapOut {
                    drop_draft: false,
                    emit: chunk.to_string(),
                };
            }
            if self.continuing {
                let emit = slice_chars(&self.attempt, self.emitted_cont_chars);
                self.emitted_cont_chars = self.attempt.chars().count();
                return OverlapOut {
                    drop_draft: false,
                    emit,
                };
            }
            // RepeatPrior rewrite-shaped diverge: emit only new chunk bytes.
            return OverlapOut {
                drop_draft: false,
                emit: chunk.to_string(),
            };
        }
        // Still matching the kept prefix (model replaying it).
        if starts_with_chars(&self.prefix, &self.attempt) {
            return OverlapOut {
                drop_draft: false,
                emit: String::new(),
            };
        }
        // Model restreamed the prefix then continued.
        if starts_with_chars(&self.attempt, &self.prefix) {
            let suffix = slice_chars(&self.attempt, self.prefix_chars);
            let suffix_chars = suffix.chars().count();
            let emit = slice_chars(&suffix, self.emitted_suffix_chars);
            self.emitted_suffix_chars = suffix_chars;
            return OverlapOut {
                drop_draft: false,
                emit,
            };
        }
        // Neither side is a prefix of the other.
        self.diverged = true;
        match self.mode {
            Mode::Resume if looks_like_continuation(&self.prefix, &self.attempt) => {
                // Handoff continuation: model omitted the kept prefix and
                // sent only the next characters (leading space/punct, or a
                // word after a whitespace-ended partial already on screen).
                self.continuing = true;
                let emit = slice_chars(&self.attempt, self.emitted_cont_chars);
                self.emitted_cont_chars = self.attempt.chars().count();
                OverlapOut {
                    drop_draft: false,
                    emit,
                }
            }
            Mode::Resume => {
                // Different full answer (free-lane failover, model restart).
                self.emitted_drop = true;
                OverlapOut {
                    drop_draft: true,
                    emit: self.attempt.clone(),
                }
            }
            Mode::RepeatPrior => OverlapOut {
                drop_draft: false,
                emit: self.attempt.clone(),
            },
        }
    }

    /// What the UI / history effectively has of this attempt.
    pub(super) fn shown(&self) -> String {
        if self.emitted_drop {
            return self.attempt.clone();
        }
        if self.continuing {
            return format!("{}{}", self.prefix, self.attempt);
        }
        if self.diverged {
            // RepeatPrior: the new step's answer alone (a new bubble after a tool).
            return self.attempt.clone();
        }
        if starts_with_chars(&self.attempt, &self.prefix) {
            return self.attempt.clone();
        }
        self.prefix.clone()
    }
}

/// Genuine handoff continuations omit the kept prefix and start with the next
/// characters — typically a leading space/newline or connecting punctuation.
/// When the partial already ends in whitespace (e.g. `"Updated "`), the model
/// may continue with the next word and no leading space; that is still a
/// continuation. A fresh answer that starts a new word after a non-whitespace
/// partial is a rewrite (free-lane failover: `"Half an"` → `"hello for free"`).
fn looks_like_continuation(prefix: &str, attempt: &str) -> bool {
    let Some(first) = attempt.chars().next() else {
        return false;
    };
    if first.is_whitespace()
        || matches!(
            first,
            ',' | ';' | ':' | '.' | '!' | '?' | ')' | ']' | '}' | '…'
        )
    {
        return true;
    }
    prefix
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace)
}

fn starts_with_chars(text: &str, prefix: &str) -> bool {
    let mut chars = text.chars();
    for expected in prefix.chars() {
        if chars.next() != Some(expected) {
            return false;
        }
    }
    true
}

fn slice_chars(text: &str, start: usize) -> String {
    text.chars().skip(start).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_prefix_emits_nothing() {
        let mut s = OverlapSuppressor::resume("First, the config lives in".into());
        let a = s.feed("First, the config ");
        assert!(!a.drop_draft);
        assert_eq!(a.emit, "");
        let b = s.feed("lives in");
        assert_eq!(b.emit, "");
        assert_eq!(s.shown(), "First, the config lives in");
    }

    #[test]
    fn continuation_emits_only_the_new_suffix() {
        let mut s = OverlapSuppressor::resume("First, the config lives in".into());
        assert_eq!(s.feed("First, the config lives in").emit, "");
        let more = s.feed(" src/app.toml.");
        assert!(!more.drop_draft);
        assert_eq!(more.emit, " src/app.toml.");
        assert_eq!(s.shown(), "First, the config lives in src/app.toml.");
        let again = s.feed(" More.");
        assert_eq!(again.emit, " More.");
    }

    #[test]
    fn genuine_non_overlapping_continuation_keeps_prefix() {
        // Handoff tells the model not to repeat what it already said.
        let mut s = OverlapSuppressor::resume("First, the config lives in".into());
        let out = s.feed(" src/app.toml.");
        assert!(!out.drop_draft, "continuation must not drop the partial");
        assert_eq!(out.emit, " src/app.toml.");
        assert_eq!(s.shown(), "First, the config lives in src/app.toml.");
        let more = s.feed(" Done.");
        assert!(!more.drop_draft);
        assert_eq!(more.emit, " Done.");
        assert_eq!(s.shown(), "First, the config lives in src/app.toml. Done.");
    }

    #[test]
    fn rewrite_drops_once_then_emits_the_new_attempt() {
        // Incomplete partial; a fresh answer from the next model replaces it.
        let mut s = OverlapSuppressor::resume("Half an".into());
        let out = s.feed("hello for free");
        assert!(out.drop_draft);
        assert_eq!(out.emit, "hello for free");
        assert_eq!(s.shown(), "hello for free");
        let next = s.feed(".");
        assert!(!next.drop_draft);
        assert_eq!(next.emit, ".");
    }

    #[test]
    fn whitespace_ended_partial_continues_with_a_word() {
        // Handoff: do not repeat. Partial ended on a word break; resume starts
        // the next word with no leading space — keep the partial, append.
        let mut s = OverlapSuppressor::resume("Updated ".into());
        let out = s.feed("src/app.toml.");
        assert!(!out.drop_draft, "must not DraftDropped a word continuation");
        assert_eq!(out.emit, "src/app.toml.");
        assert_eq!(s.shown(), "Updated src/app.toml.");
        let more = s.feed(" Done.");
        assert!(!more.drop_draft);
        assert_eq!(more.emit, " Done.");
        assert_eq!(s.shown(), "Updated src/app.toml. Done.");
    }

    #[test]
    fn unicode_chunks_match_by_char() {
        let mut s = OverlapSuppressor::resume("café déjà".into());
        assert_eq!(s.feed("café ").emit, "");
        let rest = s.feed("déjà vu");
        assert_eq!(rest.emit, " vu");
        assert_eq!(s.shown(), "café déjà vu");
    }

    #[test]
    fn prior_repeat_diverges_without_dropping() {
        let mut s = OverlapSuppressor::repeat_prior("I'll read the note.".into());
        let out = s.feed("The note says hello.");
        assert!(!out.drop_draft);
        assert_eq!(out.emit, "The note says hello.");
        assert_eq!(s.shown(), "The note says hello.");
    }
}
