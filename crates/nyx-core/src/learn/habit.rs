//! The habit miner: what the user does at the same time of day.
//!
//! Each finished run of a skill votes for the part of the day it ran in and
//! against the other three, so the belief `habit:<skill>/<part>` reads "this
//! share of the skill's runs happen then". A habit sure enough to suggest
//! becomes a quick chip in that part of the day, after the decision engine
//! has weighed it ([`super::hub::habit_chips`]). A tap is a yes to the rule
//! and a hide is a no, which rests it for a month.
//!
//! A habit also belongs to a setting. A run while a game is up votes under
//! `habit:<skill>/<part>.gaming`, and only those habits are due while a game
//! runs, so what the user does between matches does not show up at work.
//!
//! Ids only: the skill's name, the part of the day and the setting. Never
//! what was asked.

use sha2::{Digest, Sha256};

use super::belief::Beliefs;
use super::decide::{Area, Proposal};
use super::ladder::{step, Step, Undo};
use super::signal::{Kind, Signal, Subject};
use crate::amr::{
    is_profile_excluded_source, is_raw_chat_noise_node, Category, Node, NodeType, PROPOSED_TAG,
};
use crate::chips::{ChipKind, QuickChip};
use crate::skill::SkillMd;

/// The prefix of a habit chip's id (`habit-evening-tidy`).
pub const CHIP_PREFIX: &str = "habit-";
/// Habit chips on one row at most.
pub const CHIPS_MAX: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Part {
    pub const ALL: [Part; 4] = [Part::Morning, Part::Afternoon, Part::Evening, Part::Night];

    /// Morning from 5, afternoon from 12, evening from 17, night from 22.
    pub fn of_hour(hour: u32) -> Self {
        match hour % 24 {
            5..=11 => Self::Morning,
            12..=16 => Self::Afternoon,
            17..=21 => Self::Evening,
            _ => Self::Night,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Morning => "morning",
            Self::Afternoon => "afternoon",
            Self::Evening => "evening",
            Self::Night => "night",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }

    /// "in the evening", "at night".
    pub fn when(self) -> &'static str {
        match self {
            Self::Morning => "in the morning",
            Self::Afternoon => "in the afternoon",
            Self::Evening => "in the evening",
            Self::Night => "at night",
        }
    }
}

/// The end of a habit's id: the part of the day, and `.gaming` for a habit
/// that holds while a game runs.
pub fn tail(part: Part, gaming: bool) -> String {
    let setting = if gaming { ".gaming" } else { "" };
    format!("{}{setting}", part.as_str())
}

/// Reads [`tail`] back.
pub fn parse_tail(text: &str) -> Option<(Part, bool)> {
    match text.split_once('.') {
        Some((part, "gaming")) => Some((Part::parse(part)?, true)),
        Some(_) => None,
        None => Some((Part::parse(text)?, false)),
    }
}

/// "in the evening", "at night while gaming".
pub fn when(part: Part, gaming: bool) -> String {
    let setting = if gaming { " while gaming" } else { "" };
    format!("{}{setting}", part.when())
}

/// The belief for a skill in a part of the day and a setting. `None` for a
/// name that is not an id or is too long.
pub fn subject(skill: &str, part: Part, gaming: bool) -> Option<Subject> {
    Subject::new("habit", &format!("{skill}/{}", tail(part, gaming)))
}

/// A skill run finished well in local hour `hour`: one vote for that part of
/// the day and one against each other part, all in the run's own setting.
pub fn skill_run(skill: &str, hour: u32, gaming: bool, at_ms: u64) -> Vec<Signal> {
    let then = Part::of_hour(hour);
    Part::ALL
        .into_iter()
        .filter_map(|part| {
            let kind = if part == then {
                Kind::Used
            } else {
                Kind::Ignored
            };
            subject(skill, part, gaming).map(|s| Signal::new(at_ms, kind, s))
        })
        .collect()
}

/// One thing the user usually does around now.
#[derive(Debug, Clone, PartialEq)]
pub struct Habit {
    pub skill: String,
    pub part: Part,
    /// It holds while a game runs, and only then.
    pub gaming: bool,
    pub confidence: f32,
    pub evidence: f32,
}

impl Habit {
    /// The rule the decision engine counts yes and no answers under.
    pub fn rule(&self) -> Option<Subject> {
        Subject::new(
            "rule",
            &format!("habit/{}/{}", self.skill, tail(self.part, self.gaming)),
        )
    }

    /// The habit as a proposal to show its chip. Showing a chip is undone by
    /// hiding it, so it is a one-click change.
    pub fn proposal(&self) -> Option<Proposal> {
        Some(Proposal {
            area: Area::Chips,
            rule: self.rule()?,
            confidence: self.confidence,
            evidence: self.evidence,
            undo: Undo::OneClick,
            value: self.confidence,
            hard: false,
            helps: None,
            hurts: None,
            tested: false,
        })
    }

    pub fn chip_id(&self) -> String {
        format!(
            "{CHIP_PREFIX}{}-{}",
            tail(self.part, self.gaming),
            self.skill
        )
    }
}

/// The habits that hold in `part` and this setting at `now_ms`, the surest
/// first: most of the skill's runs happen then, and the belief is sure
/// enough to suggest.
pub fn due(beliefs: &Beliefs, part: Part, gaming: bool, now_ms: u64) -> Vec<Habit> {
    let mut out: Vec<Habit> = beliefs
        .iter()
        .filter(|(s, _)| s.area() == "habit")
        .filter_map(|(s, b)| {
            let (_, id) = s.as_str().split_once(':')?;
            let (skill, at) = id.rsplit_once('/')?;
            if parse_tail(at)? != (part, gaming) || !b.leans_yes()? {
                return None;
            }
            let (confidence, evidence) = (b.confidence(now_ms), b.evidence(now_ms));
            (step(confidence, evidence, Undo::OneClick) != Step::Watch).then(|| Habit {
                skill: skill.to_string(),
                part,
                gaming,
                confidence,
                evidence,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.skill.cmp(&b.skill))
    });
    out
}

/// Habits the app has seen in `part` and this setting but is not sure of:
/// they lean yes with more than one run behind them, and are still under the
/// line for a suggestion. The likeliest first. These are what an experiment
/// may try ([`super::experiment`]).
pub fn unsure(beliefs: &Beliefs, part: Part, gaming: bool, now_ms: u64) -> Vec<Habit> {
    let mut out: Vec<Habit> = beliefs
        .iter()
        .filter(|(s, _)| s.area() == "habit")
        .filter_map(|(s, b)| {
            let (_, id) = s.as_str().split_once(':')?;
            let (skill, at) = id.rsplit_once('/')?;
            if parse_tail(at)? != (part, gaming) || !b.leans_yes()? {
                return None;
            }
            let (confidence, evidence) = (b.confidence(now_ms), b.evidence(now_ms));
            (evidence >= super::experiment::MIN_EVIDENCE
                && step(confidence, evidence, Undo::OneClick) == Step::Watch)
                .then(|| Habit {
                    skill: skill.to_string(),
                    part,
                    gaming,
                    confidence,
                    evidence,
                })
        })
        .collect();
    out.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.skill.cmp(&b.skill))
    });
    out
}

/// The chip for a habit the app is trying on purpose: the habit's own chip,
/// saying that it is a try.
pub fn trial_chip(habit: &Habit, skills: &[SkillMd], score: f32) -> Option<QuickChip> {
    let mut chip = chip(habit, skills, score)?;
    chip.hint = format!(
        "Trying this: you sometimes run it {}",
        when(habit.part, habit.gaming)
    );
    Some(chip)
}

/// Reads [`Habit::chip_id`] back: the skill, the part of the day, the setting.
fn parse_chip_id(chip_id: &str) -> Option<(&str, Part, bool)> {
    let (at, skill) = chip_id.strip_prefix(CHIP_PREFIX)?.split_once('-')?;
    let (part, gaming) = parse_tail(at)?;
    Some((skill, part, gaming))
}

/// The belief behind a habit chip's id. `None` for any other chip.
pub fn chip_subject(chip_id: &str) -> Option<Subject> {
    let (skill, part, gaming) = parse_chip_id(chip_id)?;
    subject(skill, part, gaming)
}

/// The rule behind a habit chip's id, for its tap or hide. `None` for any
/// other chip.
pub fn chip_rule(chip_id: &str) -> Option<Subject> {
    let (skill, part, gaming) = parse_chip_id(chip_id)?;
    Habit {
        skill: skill.to_string(),
        part,
        gaming,
        confidence: 0.0,
        evidence: 0.0,
    }
    .rule()
}

/// The chip for a habit, when the skill is still installed. A tap asks for
/// the skill the way the skill's own chip does.
pub fn chip(habit: &Habit, skills: &[SkillMd], score: f32) -> Option<QuickChip> {
    let skill = skills
        .iter()
        .find(|s| crate::skill::skill_dir_name(&s.name) == habit.skill)?;
    Some(QuickChip {
        id: habit.chip_id(),
        score,
        hint: format!("You often run this {}", when(habit.part, habit.gaming)),
        ..skill_chip(skill)
    })
}

/// What a habit chip for `skill` says and sends, whichever habit it is.
pub fn skill_chip(skill: &SkillMd) -> QuickChip {
    QuickChip {
        id: format!("{CHIP_PREFIX}{}", crate::skill::skill_dir_name(&skill.name)),
        label: crate::chips::chip_label(&skill.name.replace('-', " ")),
        value: crate::skill::skill_use_in_chat_prompt(&skill.slash, &skill.name),
        kind: ChipKind::Chat,
        score: 0.0,
        hint: String::new(),
        primary: false,
    }
}

/// Raw QA / shell / tool-steering markers that must never enter contextual habits,
/// coaching briefs, or Pulse topics even when phrased as an ongoing action.
const RAW_CHAT_COMMAND_MARKERS: &[&str] = &[
    "qa check",
    "smoke check",
    "sanity check",
    "reply with just",
    "reply only with",
    "respond with just",
    "respond with only",
    "answer with just",
    "answer only with",
    "run the shell command",
    "run shell command",
    "execute the command",
    "execute command",
    "don't just plan",
    "dont just plan",
    "do not just plan",
    "summarize when done",
    "actually investigate",
    "drive the desktop now",
    "look_at_screen",
    "run_command",
    "computer-use",
    "computer use tool",
    "read the card",
    "work that card",
    "working that card",
    "continue working",
    "you stopped again",
    "keep going",
    "(previous ask:",
];

/// Sanitize a contextual memory field (`body`, `learned`, `why_saved`, or
/// `continue_learning`), rejecting secrets, raw chat chitchat, ephemeral
/// questions, redirects, and QA/shell command prompts.
pub fn sanitize_context_field(raw: &str, allow_action_verb: bool) -> Option<String> {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty()
        || !crate::is_plain_text(&clean)
        || crate::text_quality::contains_tier_a(&clean)
        || crate::text_quality::classify_sensitivity(&clean)
            == crate::text_quality::Sensitivity::PersonalSensitive
    {
        return None;
    }
    let lower = clean.to_ascii_lowercase();
    if clean.starts_with("New direction:")
        || lower.contains("(previous ask:")
        || crate::learning::is_greeting_chitchat(&clean)
        || crate::learning::is_ephemeral_question(&clean)
        || RAW_CHAT_COMMAND_MARKERS.iter().any(|m| lower.contains(m))
    {
        return None;
    }
    if !allow_action_verb && !crate::learning::is_durable_fact(&clean) {
        return None;
    }
    Some(clean)
}

/// True when an AMR node is a non-noise, non-stale, non-excluded user-model
/// insight safe to feed into behavioral habits, coaching, and Pulse.
pub fn is_eligible_context_node(node: &Node, now_ms: u64) -> bool {
    if !node.node_type.is_user_model()
        || is_profile_excluded_source(&node.source)
        || is_raw_chat_noise_node(node)
        || node.is_stale(now_ms)
        || node.tags.iter().any(|t| t == PROPOSED_TAG)
        || crate::amr::node_is_private_sensitive(node)
        || crate::amr::node_contains_tier_a_secret(node)
    {
        return false;
    }
    let body_trimmed = node.body.trim();
    if !body_trimmed.is_empty() && sanitize_context_field(body_trimmed, false).is_none() {
        return false;
    }
    let has_body = sanitize_context_field(body_trimmed, false).is_some();
    let has_learned = sanitize_context_field(&node.learned, false).is_some();
    has_body || has_learned
}

/// A structured behavioral habit and/or active learning loop extracted from a
/// synthesized AMR contextual card (`learned`, `continue_learning`, `why_saved`,
/// `category`).
#[derive(Debug, Clone, PartialEq)]
pub struct ContextHabit {
    pub node_id: String,
    pub category: String,
    pub summary: String,
    pub why_saved: String,
    pub learned: String,
    pub continue_learning: String,
    pub confidence: f32,
    pub evidence: u32,
    pub updated: String,
}

fn safe_subject_slug(category: &str, key_material: &str) -> String {
    let cat: String = category
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let cat = cat.trim_matches('-');
    let cat = if cat.is_empty() { "about" } else { cat };
    let cat_short: String = cat.chars().take(16).collect();
    let digest = Sha256::digest(key_material.as_bytes());
    let hex_part = &hex::encode(digest)[..16];
    format!("{cat_short}/{hex_part}")
}

impl ContextHabit {
    /// True when the card carries an active `continue_learning` improvement loop.
    pub fn has_active_loop(&self) -> bool {
        !self.continue_learning.is_empty()
    }

    /// Stable, plain-word-free belief subject (`context:<cat>/<hash>`) for this habit.
    pub fn subject(&self) -> Option<Subject> {
        let material = format!("{}:{}:{}", self.category, self.node_id, self.habit_text());
        Subject::new("context", &safe_subject_slug(&self.category, &material))
    }

    /// Stable, plain-word-free belief subject (`loop:<cat>/<hash>`) for the
    /// active `continue_learning` thread when present.
    pub fn loop_subject(&self) -> Option<Subject> {
        self.has_active_loop().then(|| {
            let material = format!(
                "{}:{}:{}",
                self.category, self.node_id, self.continue_learning
            );
            Subject::new("loop", &safe_subject_slug(&self.category, &material))
        })?
    }

    /// Which revision of the card this is: a short hash of what it says. How
    /// often or when it was seen is not part of it, so a touch or a duplicate
    /// write keeps the revision.
    pub fn revision(&self) -> u32 {
        let said = [
            &self.category,
            &self.summary,
            &self.why_saved,
            &self.learned,
            &self.continue_learning,
        ]
        .map(|part| part.to_lowercase())
        .join("\0");
        let hash = Sha256::digest(said.as_bytes());
        u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])
    }

    /// The core synthesized lesson (`learned` if set, otherwise `summary`).
    pub fn habit_text(&self) -> &str {
        if !self.learned.is_empty() {
            &self.learned
        } else {
            &self.summary
        }
    }

    /// Single-line behavioral habit description with category tag.
    pub fn habit_line(&self) -> String {
        let core = self.habit_text();
        if self.why_saved.is_empty() {
            format!("[{}] {}", self.category, core)
        } else {
            format!("[{}] {} (why: {})", self.category, core, self.why_saved)
        }
    }

    /// Single-line active `continue_learning` directive with category tag.
    pub fn loop_line(&self) -> Option<String> {
        self.has_active_loop()
            .then(|| format!("[{}] {}", self.category, self.continue_learning))
    }
}

/// Extract structured contextual habits and active learning loops from `nodes`,
/// filtering out raw chat noise, stale cards, and non-durable fragments.
pub fn extract_context_habits(nodes: &[Node], now_ms: u64) -> Vec<ContextHabit> {
    let mut out: Vec<ContextHabit> = nodes
        .iter()
        .filter(|n| is_eligible_context_node(n, now_ms))
        .filter(|n| {
            n.has_context_fields()
                || n.node_type == NodeType::Routine
                || matches!(n.category(), Category::Habits | Category::HowToHelp)
        })
        .filter_map(|n| {
            let summary = sanitize_context_field(&n.body, false).unwrap_or_default();
            let learned = sanitize_context_field(&n.learned, false).unwrap_or_default();
            let why_saved = sanitize_context_field(&n.why_saved, false).unwrap_or_default();
            let continue_learning =
                sanitize_context_field(&n.continue_learning, true).unwrap_or_default();
            if summary.is_empty() && learned.is_empty() && continue_learning.is_empty() {
                return None;
            }
            let category = n.category_name().trim().to_ascii_lowercase();
            let category = if category.is_empty() {
                n.category().as_str().to_string()
            } else {
                category
            };
            Some(ContextHabit {
                node_id: n.id.clone(),
                category,
                summary,
                why_saved,
                learned,
                continue_learning,
                confidence: n.confidence,
                evidence: n.profile.evidence(),
                updated: n.updated.clone(),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.has_active_loop()
            .cmp(&a.has_active_loop())
            .then_with(|| b.confidence.total_cmp(&a.confidence))
            .then_with(|| b.evidence.cmp(&a.evidence))
            .then_with(|| b.updated.cmp(&a.updated))
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    out
}

/// Convert eligible contextual cards into hashed-id learning [`Signal`]s so
/// `Beliefs` tracks verified contextual habits and active improvement loops
/// without ever storing raw user text in signal subjects. A sealed card gives
/// none.
pub fn context_habit_signals(nodes: &[Node], now_ms: u64) -> Vec<Signal> {
    let open: Vec<Node> = nodes
        .iter()
        .filter(|n| !n.sensitivity.sealed())
        .cloned()
        .collect();
    let mut out = Vec::new();
    for h in extract_context_habits(&open, now_ms) {
        let rev = Some(h.revision());
        let mut push = |kind, subject| {
            out.push(Signal {
                rev,
                ..Signal::new(now_ms, kind, subject)
            });
        };
        let kind = if h.confidence >= 0.7 {
            Kind::Succeeded
        } else {
            Kind::Used
        };
        if let Some(sub) = h.subject() {
            push(kind, sub);
        }
        if let Some(loop_sub) = h.loop_subject() {
            push(Kind::Used, loop_sub);
        }
    }
    out
}

/// Active `continue_learning` loops extracted from eligible contextual cards,
/// prioritized by confidence, evidence, and recency.
pub fn active_learning_loops(nodes: &[Node], now_ms: u64, limit: usize) -> Vec<ContextHabit> {
    if limit == 0 {
        return Vec::new();
    }
    extract_context_habits(nodes, now_ms)
        .into_iter()
        .filter(ContextHabit::has_active_loop)
        .take(limit)
        .collect()
}

/// Render a bounded behavioral brief from contextual cards, prioritizing active
/// `continue_learning` loops first so execution habits refine across turns,
/// followed by verified `learned` habits.
pub fn behavioral_brief(nodes: &[Node], now_ms: u64, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let habits = extract_context_habits(nodes, now_ms);
    if habits.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut push_line = |line: &str| {
        let line = line.trim();
        if line.is_empty() || !crate::is_plain_text(line) {
            return false;
        }
        let needed = line.len() + usize::from(!out.is_empty());
        if out.len() + needed > max_chars {
            return false;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        true
    };

    let loops: Vec<&ContextHabit> = habits.iter().filter(|h| h.has_active_loop()).collect();
    if !loops.is_empty() {
        let _ = push_line("Active continue-learning loops:");
        for h in loops.iter().take(4) {
            if let Some(line) = h.loop_line() {
                if !push_line(&format!("- {line}")) {
                    break;
                }
            }
        }
    }

    let learned: Vec<&ContextHabit> = habits
        .iter()
        .filter(|h| !h.habit_text().is_empty())
        .collect();
    if !learned.is_empty() {
        let _ = push_line("Learned habits:");
        for h in learned.iter().take(4) {
            if !push_line(&format!("- {}", h.habit_line())) {
                break;
            }
        }
    }
    out
}
