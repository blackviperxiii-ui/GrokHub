//! The per-turn voice notes. Nyx is the only voice, so a chat never hands off
//! to another one mid-conversation. Each turn's note keeps her from drifting
//! back to the model's default over a long chat ([`depth_note`]), and a low
//! mood asks for a gentler tone inside her own voice ([`LOW_MOOD_TONE`]).

use crate::personality::Personality;

/// Added to the turn note when the mood is low. The voice does not change.
pub const LOW_MOOD_TONE: &str = "They sound low or unwell: be gentler inside your own voice; no jokes at their expense; keep your usual style.";

/// The short reminder every turn carries so a voice doesn't drift back to the
/// model's default over a long chat: the voice's name and its first sentence
/// of tone rules after the honesty line.
pub fn depth_note(p: &Personality) -> String {
    let rules = p.tone_rules.trim();
    let first = rules
        .split_inclusive(". ")
        .find(|s| !s.contains("sycophantic"))
        .unwrap_or(rules)
        .trim();
    let mut first: String = first.chars().take(180).collect();
    if !first.ends_with('.') {
        first.push('.');
    }
    format!("Stay in voice: {}. {first}", p.name.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_is_short_and_names_nyx() {
        let nyx = crate::personality::nyx();
        let note = depth_note(&nyx);
        assert!(
            note.starts_with(&format!("Stay in voice: {}.", nyx.name)),
            "{note}"
        );
        assert!(!note.contains("sycophantic"));
        assert!(note.len() <= 240, "{note}");
    }
}
