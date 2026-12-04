//! Round 3 item 37: no live coaching during a match whose publisher bars it.
//!
//! Riot's third-party policy bans apps "drawing conclusions for you during
//! gameplay". While a game from [`crate::game_profile::MATCH_RULES`] is in a
//! match, the router answers a gameplay-advice ask with [`refusal`] instead
//! of sending it. Only advice is held: settings and performance help, and a
//! look back at a match that ended, still go through, and so does anything
//! that isn't about playing.
//!
//! [`gameplay_advice`] is deliberately narrow, so it blocks as little as it
//! can: the ask has to be a request (a question form or "tips", "best",
//! "counter") and name a gameplay subject (a build, a lane, a site, a
//! fight). A word about settings or a finished match lets it through.

use crate::game_profile::LiveMatch;

/// Openings and words that make a message a request for advice.
const ASKS: &[&str] = &[
    "how do i",
    "how should i",
    "how can i",
    "how to",
    "what should i",
    "what do i",
    "what's the best",
    "whats the best",
    "which",
    "should i",
    "where should",
    "where do i",
    "when should",
    "when do i",
    "tell me",
    "give me",
    "help me",
    "best",
    "tip",
    "tips",
    "strat",
    "strats",
    "strategy",
    "counter",
    "advice",
];

/// Gameplay subjects across Riot's games. Whole words.
const PLAY: &[&str] = &[
    // Items and loadouts.
    "build",
    "item",
    "items",
    "buy",
    "rune",
    "runes",
    "augment",
    "augments",
    "eco",
    "force",
    // Map and objectives.
    "lane",
    "laning",
    "gank",
    "jungle",
    "jungler",
    "dragon",
    "drake",
    "baron",
    "herald",
    "ward",
    "objective",
    "rotate",
    "rotation",
    "push",
    "split",
    "site",
    "plant",
    "defuse",
    "retake",
    "angle",
    "peek",
    // Fights and matchups.
    "fight",
    "teamfight",
    "engage",
    "trade",
    "duel",
    "combo",
    "beat",
    "counter",
    "matchup",
    "enemy",
    "enemies",
    "comp",
    "carry",
    "win",
    "round",
    "ult",
    "ultimate",
    "ability",
    "abilities",
    "utility",
    "smoke",
    "smokes",
    "flash",
];

/// Words that make an ask about settings, the PC or a match that ended.
const EXEMPT: &[&str] = &[
    "setting",
    "settings",
    "sensitivity",
    "sens",
    "dpi",
    "fps",
    "graphics",
    "keybind",
    "keybinds",
    "crosshair",
    "resolution",
    "driver",
    "drivers",
    "lag",
    "stutter",
    "latency",
    "audio",
    "mic",
    "review",
    "replay",
    "vod",
    "recap",
    "stats",
    "postgame",
    "post-game",
    "last game",
    "last match",
    "that game",
    "that match",
    "after the game",
    "after the match",
    "patch notes",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// `phrase` (one or more words) appears in `words` as whole words.
fn has(words: &[String], phrase: &str) -> bool {
    let want: Vec<&str> = phrase.split(' ').collect();
    words
        .windows(want.len())
        .any(|w| w.iter().zip(&want).all(|(a, b)| a == b))
}

/// Whether `text` asks for gameplay advice.
pub fn gameplay_advice(text: &str) -> bool {
    let w = words(text);
    if w.is_empty() || EXEMPT.iter().any(|p| has(&w, p)) {
        return false;
    }
    let asks = text.trim_end().ends_with('?') || ASKS.iter().any(|p| has(&w, p));
    asks && PLAY.iter().any(|p| has(&w, p))
}

/// The one line sent instead of advice during `m`.
pub fn refusal(m: &LiveMatch) -> String {
    format!(
        "{} doesn't allow live coaching during a {} match, so I'll hold gameplay tips until it ends. Settings help and a look back at the match are fine anytime.",
        m.rule.publisher, m.game
    )
}

/// The refusal for `text` when it asks for advice and a barred match is up.
/// Checks the words first, so most messages never list processes.
pub fn hold(text: &str) -> Option<String> {
    hold_during(text, crate::game_profile::live_match_now)
}

/// [`hold`] with the live match read by `live`.
pub fn hold_during(text: &str, live: impl FnOnce() -> Option<LiveMatch>) -> Option<String> {
    if !gameplay_advice(text) {
        return None;
    }
    live().map(|m| refusal(&m))
}

/// One structured behavioral coaching note extracted from a non-noise
/// contextual AMR card (`learned`, `continue_learning`, `why_saved`, `category`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoachingNote {
    pub category: String,
    pub learned: String,
    pub continue_learning: String,
    pub why_saved: String,
}

/// Compact behavioral coaching brief surfacing active `continue_learning` loops
/// and verified execution habits for the agent harness.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoachingBrief {
    pub notes: Vec<CoachingNote>,
    pub active_loops: Vec<String>,
}

impl CoachingBrief {
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.active_loops.is_empty()
    }

    /// Render plain-text coaching guidance prioritizing active `continue_learning`
    /// loops so execution habits refine across turns instead of repeating mistakes.
    pub fn render(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut out = String::from("Behavioral coaching from contextual memory:\n");
        if !self.active_loops.is_empty() {
            out.push_str("Continue learning (refine across turns):\n");
            for line in &self.active_loops {
                if crate::is_plain_text(line) {
                    out.push_str(&format!("- {line}\n"));
                }
            }
        }
        let learned_lines: Vec<String> = self
            .notes
            .iter()
            .filter(|n| !n.learned.is_empty())
            .map(|n| {
                if n.why_saved.is_empty() {
                    format!("[{}] {}", n.category, n.learned)
                } else {
                    format!("[{}] {} ({})", n.category, n.learned, n.why_saved)
                }
            })
            .filter(|line| crate::is_plain_text(line))
            .collect();
        if !learned_lines.is_empty() {
            out.push_str("Learned execution habits:\n");
            for line in learned_lines {
                out.push_str(&format!("- {line}\n"));
            }
        }
        out.trim_end().to_string()
    }
}

fn coaching_brief_from_habits(
    habits: Vec<crate::learn::habit::ContextHabit>,
    max_notes: usize,
) -> CoachingBrief {
    if max_notes == 0 || habits.is_empty() {
        return CoachingBrief::default();
    }
    let mut notes = Vec::new();
    let mut active_loops = Vec::new();
    for h in habits.into_iter().take(max_notes) {
        if let Some(loop_line) = h.loop_line() {
            active_loops.push(loop_line);
        }
        let learned = h.habit_text().to_string();
        if !learned.is_empty() || !h.continue_learning.is_empty() {
            notes.push(CoachingNote {
                category: h.category,
                learned,
                continue_learning: h.continue_learning,
                why_saved: h.why_saved,
            });
        }
    }
    CoachingBrief {
        notes,
        active_loops,
    }
}

/// Build a behavioral coaching brief from eligible contextual AMR nodes,
/// excluding `is_raw_chat_noise_node`, stale cards, and non-durable fragments.
pub fn coaching_brief(nodes: &[crate::amr::Node], now_ms: u64, max_notes: usize) -> CoachingBrief {
    let habits = crate::learn::habit::extract_context_habits(nodes, now_ms);
    coaching_brief_from_habits(habits, max_notes)
}

/// Build a turn-relevant coaching brief, matching `user_ask` keywords while
/// always prioritizing active `continue_learning` loops.
pub fn relevant_coaching_brief(
    nodes: &[crate::amr::Node],
    user_ask: &str,
    now_ms: u64,
    max_notes: usize,
) -> CoachingBrief {
    if max_notes == 0 {
        return CoachingBrief::default();
    }
    let mut habits = crate::learn::habit::extract_context_habits(nodes, now_ms);
    if habits.is_empty() {
        return CoachingBrief::default();
    }
    let ask_words: std::collections::HashSet<String> = words(user_ask)
        .into_iter()
        .filter(|w| w.len() >= 3)
        .collect();
    if !ask_words.is_empty() {
        let overlap = |h: &crate::learn::habit::ContextHabit| -> usize {
            let combined = format!(
                "{} {} {} {}",
                h.category,
                h.habit_text(),
                h.continue_learning,
                h.why_saved
            );
            words(&combined)
                .into_iter()
                .filter(|w| ask_words.contains(w))
                .count()
        };
        habits.sort_by(|a, b| {
            b.has_active_loop()
                .cmp(&a.has_active_loop())
                .then_with(|| overlap(b).cmp(&overlap(a)))
                .then_with(|| b.confidence.total_cmp(&a.confidence))
                .then_with(|| b.evidence.cmp(&a.evidence))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
    }
    coaching_brief_from_habits(habits, max_notes)
}

/// Convenience wrapper reading live nodes directly from an [`crate::amr::AmrStore`].
pub fn coaching_brief_from_store(
    store: &crate::amr::AmrStore,
    user_ask: Option<&str>,
    now_ms: u64,
    max_notes: usize,
) -> CoachingBrief {
    let (nodes, _) = store.recallable();
    match user_ask {
        Some(ask) => relevant_coaching_brief(&nodes, ask, now_ms, max_notes),
        None => coaching_brief(&nodes, now_ms, max_notes),
    }
}

#[cfg(test)]
#[path = "live_coaching_tests.rs"]
mod tests;
