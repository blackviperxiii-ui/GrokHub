//! Reconcile a retried stream against text the chat already showed.

/// Holds the prefix already on screen and emits only what this attempt adds.
pub(super) struct OverlapSuppressor {
    prefix: String,
    prefix_chars: usize,
    diverged: bool,
    drop_on_diverge: bool,
    emitted_drop: bool,
    attempt: String,
    emitted_suffix_chars: usize,
}

/// What one visible chunk should do to the chat.
pub(super) struct OverlapOut {
    pub drop_draft: bool,
    pub emit: String,
}

impl OverlapSuppressor {
    /// Resume a cut-off reply: a rewrite drops the draft already shown.
    pub(super) fn resume(prefix: String) -> Self {
        Self::new(prefix, true)
    }

    /// A later step repeating the previous assistant text: keep that text,
    /// and if this step diverges emit the new answer without dropping it.
    pub(super) fn repeat_prior(prefix: String) -> Self {
        Self::new(prefix, false)
    }

    fn new(prefix: String, drop_on_diverge: bool) -> Self {
        let prefix_chars = prefix.chars().count();
        Self {
            prefix,
            prefix_chars,
            diverged: false,
            drop_on_diverge,
            emitted_drop: false,
            attempt: String::new(),
            emitted_suffix_chars: 0,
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
            return OverlapOut {
                drop_draft: false,
                emit: chunk.to_string(),
            };
        }
        if starts_with_chars(&self.prefix, &self.attempt) {
            return OverlapOut {
                drop_draft: false,
                emit: String::new(),
            };
        }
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
        self.diverged = true;
        let drop_draft = self.drop_on_diverge && !self.emitted_drop;
        if drop_draft {
            self.emitted_drop = true;
        }
        OverlapOut {
            drop_draft,
            emit: self.attempt.clone(),
        }
    }

    /// What the UI effectively has of this attempt.
    pub(super) fn shown(&self) -> String {
        if self.diverged {
            return self.attempt.clone();
        }
        if starts_with_chars(&self.attempt, &self.prefix) {
            return self.attempt.clone();
        }
        self.prefix.clone()
    }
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
    fn rewrite_drops_once_then_emits_the_new_attempt() {
        let mut s = OverlapSuppressor::resume("Cleaning the temp folder now".into());
        let out = s.feed("All done.");
        assert!(out.drop_draft);
        assert_eq!(out.emit, "All done.");
        assert_eq!(s.shown(), "All done.");
        let next = s.feed(" Thanks.");
        assert!(!next.drop_draft);
        assert_eq!(next.emit, " Thanks.");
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
    }
}
