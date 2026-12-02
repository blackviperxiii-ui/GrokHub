//! Predicted replies for the agent's question card.
//!
//! A question offers its options as one-tap chips instead of fixed buttons,
//! the agent's recommended one first, then the ones this person picks most.
//! Typing a reply always works too. No model call: everything here is local.
//! No card offers replies to a plan: a chat works in the same turn, so no
//! plan waits on a person.
//!
//! Safety approvals (Allow once / Always allow / Deny) are not built here and
//! keep their own explicit buttons.

use crate::chips::ChipMemory;
use crate::wire::ElicitChoice;

/// One pick stops counting up here, so an old habit can still be overtaken.
const PICK_CAP: u32 = 50;

/// What one reply chip does when tapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyAct {
    /// One tap sends this text as the reply.
    Send(String),
    /// Puts this text in the reply box, focused, for the person to finish.
    Prefill(String),
    /// Sets the card aside. Nothing is sent.
    Dismiss,
}

/// One predicted reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyChip {
    /// What the pick is remembered under (`ask:yes`).
    pub key: String,
    pub label: String,
    pub act: ReplyAct,
}

/// The question's options as one-tap replies: the agent's recommended one
/// first, then the ones this person picks most, then the agent's order.
/// Every option stays; the agent chose them.
pub fn question_reply_chips(options: &[ElicitChoice], memory: &ChipMemory) -> Vec<ReplyChip> {
    let mut out: Vec<(bool, ReplyChip)> = options
        .iter()
        .filter(|o| !o.label.trim().is_empty())
        .map(|o| {
            let label = o.label.trim();
            (
                o.recommended,
                reply(
                    &question_key(label),
                    label,
                    ReplyAct::Send(label.to_string()),
                ),
            )
        })
        .collect();
    // Stable: equal keys keep the agent's order.
    out.sort_by_key(|(recommended, c)| (!*recommended, std::cmp::Reverse(picks(memory, &c.key))));
    out.into_iter().map(|(_, c)| c).collect()
}

fn question_key(label: &str) -> String {
    let words: Vec<String> = label
        .split_whitespace()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    format!("ask:{}", words.join(" "))
}

/// Note that `key` was picked, so it ranks higher on the next card.
pub fn remember_reply_pick(memory: &mut ChipMemory, key: &str, now_ms: u64) {
    if key.trim().is_empty() {
        return;
    }
    let n = memory.reply_picks.entry(key.to_string()).or_insert(0);
    *n = (*n + 1).min(PICK_CAP);
    memory.updated_at = now_ms;
    // The learning engine counts it too, so the habit fades with time and
    // shows under what the app learned.
    crate::learn::hub::note_all(crate::learn::sources::reply_picked(key, now_ms));
}

fn picks(memory: &ChipMemory, key: &str) -> u32 {
    memory.reply_picks.get(key).copied().unwrap_or(0)
}

fn reply(key: &str, label: &str, act: ReplyAct) -> ReplyChip {
    ReplyChip {
        key: key.to_string(),
        label: label.to_string(),
        act,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(chips: &[ReplyChip]) -> Vec<&str> {
        chips.iter().map(|c| c.label.as_str()).collect()
    }

    fn choice(label: &str, recommended: bool) -> ElicitChoice {
        ElicitChoice {
            label: label.into(),
            description: String::new(),
            recommended,
        }
    }

    #[test]
    fn a_question_offers_only_its_named_options() {
        let opts = [
            choice("  ", false),
            choice("Back up the config", false),
            choice("\t", true),
        ];
        let chips = question_reply_chips(&opts, &ChipMemory::default());
        assert_eq!(labels(&chips), vec!["Back up the config"]);
        assert_eq!(chips[0].key, "ask:back up the config");
    }

    #[test]
    fn a_new_person_sees_the_recommended_option_first_and_each_sends_its_words() {
        let opts = [
            choice("Back up", false),
            choice("Update the GPU driver", true),
            choice("Reboot", false),
        ];
        let chips = question_reply_chips(&opts, &ChipMemory::default());
        assert_eq!(
            labels(&chips),
            vec!["Update the GPU driver", "Back up", "Reboot"]
        );
        assert_eq!(chips[0].act, ReplyAct::Send("Update the GPU driver".into()));
        assert_eq!(chips[2].act, ReplyAct::Send("Reboot".into()));
    }

    /// No reply row is built for a plan: a card with no options offers no
    /// chips, so nothing offers "Yes, go".
    #[test]
    fn no_reply_row_offers_a_go_ahead_for_a_plan() {
        let mut mem = ChipMemory::default();
        remember_reply_pick(&mut mem, "plan:go", 10);
        assert_eq!(question_reply_chips(&[], &mem), Vec::new());
        let chips = question_reply_chips(&[choice("Keep it", false)], &mem);
        assert_eq!(labels(&chips), vec!["Keep it"]);
    }

    #[test]
    fn the_reply_this_person_picks_most_leads() {
        let mut mem = ChipMemory::default();
        for _ in 0..3 {
            remember_reply_pick(&mut mem, "ask:skip it", 10);
        }
        remember_reply_pick(&mut mem, "ask:ask later", 11);
        let opts = [
            choice("Keep it", false),
            choice("Ask later", false),
            choice("Skip it", false),
        ];
        let chips = question_reply_chips(&opts, &mem);
        assert_eq!(labels(&chips), vec!["Skip it", "Ask later", "Keep it"]);
        assert_eq!(mem.reply_picks["ask:skip it"], 3);
        assert_eq!(mem.updated_at, 11);
    }

    #[test]
    fn picks_stop_counting_at_the_cap() {
        let mut mem = ChipMemory::default();
        for _ in 0..80 {
            remember_reply_pick(&mut mem, "plan:go", 1);
        }
        assert_eq!(mem.reply_picks["plan:go"], 50);
        remember_reply_pick(&mut mem, "  ", 2);
        assert_eq!(mem.reply_picks.len(), 1);
    }

    #[test]
    fn question_options_put_recommended_then_habit_then_agent_order() {
        let mut mem = ChipMemory::default();
        remember_reply_pick(&mut mem, "ask:skip it", 1);
        let opts = [
            choice("Keep it", false),
            choice("Skip it", false),
            choice("Ask later", true),
            choice("  ", false),
        ];
        let chips = question_reply_chips(&opts, &mem);
        assert_eq!(labels(&chips), vec!["Ask later", "Skip it", "Keep it"]);
        assert_eq!(chips[1].key, "ask:skip it");
        assert_eq!(chips[1].act, ReplyAct::Send("Skip it".into()));
    }

    #[test]
    fn a_long_option_is_sent_whole() {
        let long = "word ".repeat(60);
        let chips = question_reply_chips(&[choice(&long, false)], &ChipMemory::default());
        let ReplyAct::Send(text) = &chips[0].act else {
            panic!("an option chip sends");
        };
        assert_eq!(text, long.trim());
        assert_eq!(text.chars().count(), 299);
    }
}
