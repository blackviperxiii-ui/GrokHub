//! What a workflow says when a check ends: a step passed, a step failed and
//! goes back with the reason, or the card is Blocked and needs you. The facts
//! are the same in every voice; the active personality only adds its opener.
//! With no personality, the plain line is all there is.

use crate::personality::{Emoji, Personality, Verbosity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckIn {
    Passed {
        step: String,
        next: Option<String>,
    },
    Failed {
        step: String,
        reason: String,
        attempt: u32,
        max: u32,
    },
    Blocked {
        step: String,
        reason: String,
    },
}

#[derive(Clone, Copy)]
enum Mood {
    Good,
    Bad,
    Stuck,
}

impl CheckIn {
    /// The facts, with no voice.
    pub fn plain(&self) -> String {
        match self {
            Self::Passed {
                step,
                next: Some(next),
            } => format!("{step} passed its check. Next: {next}."),
            Self::Passed { step, next: None } => {
                format!("{step} passed its check. The workflow is done.")
            }
            Self::Failed {
                step,
                reason,
                attempt,
                max,
            } => format!("{step} failed its check: {reason}. Try {attempt} of {max}, so it goes back to be fixed."),
            Self::Blocked { step, reason } => {
                format!("{step} is blocked: {reason}. It needs you.")
            }
        }
    }

    fn mood(&self) -> Mood {
        match self {
            Self::Passed { .. } => Mood::Good,
            Self::Failed { .. } => Mood::Bad,
            Self::Blocked { .. } => Mood::Stuck,
        }
    }
}

fn opener(p: &Personality, mood: Mood) -> Option<&'static str> {
    let line = match (p.id.as_str(), mood) {
        ("nyx", Mood::Good) => "Nice, that one's through.",
        ("nyx", Mood::Bad) => "Not quite yet.",
        ("nyx", Mood::Stuck) => "I hit a wall here.",
        ("viper", Mood::Good) => "Clean pass.",
        ("viper", Mood::Bad) => "Missed.",
        ("viper", Mood::Stuck) => "Hard stop.",
        ("pirate", Mood::Good) => "Aye, she holds.",
        ("pirate", Mood::Bad) => "Blast, she took water.",
        ("pirate", Mood::Stuck) => "We're run aground.",
        _ if p.verbosity == Verbosity::Terse => return None,
        (_, Mood::Good) => "Good news.",
        (_, Mood::Bad) => "Heads up.",
        (_, Mood::Stuck) => "This one needs you.",
    };
    Some(line)
}

fn emoji(p: &Personality, mood: Mood) -> &'static str {
    match (p.emoji, mood) {
        (Emoji::None, _) => "",
        (_, Mood::Good) => " ✅",
        (_, Mood::Bad) => " 🔁",
        (_, Mood::Stuck) => " ⛔",
    }
}

/// The check-in in `voice`'s words, or [`CheckIn::plain`] with none.
pub fn voiced(c: &CheckIn, voice: Option<&Personality>) -> String {
    let plain = c.plain();
    let Some(p) = voice else { return plain };
    let mood = c.mood();
    let mut out = String::new();
    if let Some(addr) = p.address.as_deref().filter(|a| !a.trim().is_empty()) {
        let mut chars = addr.trim().chars();
        if let Some(first) = chars.next() {
            out.push_str(&first.to_uppercase().collect::<String>());
            out.push_str(chars.as_str());
            out.push_str(", ");
        }
    }
    if let Some(line) = opener(p, mood) {
        out.push_str(line);
        out.push(' ');
    }
    out.push_str(&plain);
    out.push_str(emoji(p, mood));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personality::{builtin, builtins, DEFAULT_ID};

    fn failed() -> CheckIn {
        CheckIn::Failed {
            step: "Test".into(),
            reason: "command check failed (shell): exit 3".into(),
            attempt: 1,
            max: 3,
        }
    }

    #[test]
    fn with_personality_off_the_check_in_is_the_plain_fallback() {
        assert_eq!(
            voiced(&failed(), None),
            "Test failed its check: command check failed (shell): exit 3. Try 1 of 3, so it goes back to be fixed."
        );
        assert_eq!(
            voiced(
                &CheckIn::Passed {
                    step: "Build".into(),
                    next: Some("Test".into())
                },
                None
            ),
            "Build passed its check. Next: Test."
        );
        assert_eq!(
            voiced(
                &CheckIn::Passed {
                    step: "Done".into(),
                    next: None
                },
                None
            ),
            "Done passed its check. The workflow is done."
        );
        assert_eq!(
            voiced(
                &CheckIn::Blocked {
                    step: "Launch".into(),
                    reason: "3 failed checks".into()
                },
                None
            ),
            "Launch is blocked: 3 failed checks. It needs you."
        );
    }

    #[test]
    fn nyx_adds_her_opener_and_keeps_the_facts() {
        let nyx = builtin(DEFAULT_ID);
        assert_eq!(nyx.id, "nyx");
        let line = voiced(&failed(), Some(&nyx));
        assert!(line.contains(&failed().plain()), "{line}");
        assert!(line.contains("Not quite yet."), "{line}");
    }

    #[test]
    fn every_voice_keeps_the_plain_facts() {
        let c = CheckIn::Blocked {
            step: "Launch".into(),
            reason: "3 failed checks".into(),
        };
        for p in builtins() {
            assert!(voiced(&c, Some(&p)).contains(&c.plain()), "{}", p.id);
        }
    }
}
