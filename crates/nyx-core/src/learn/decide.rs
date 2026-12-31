//! The decision engine: the one place a change the app would make on its
//! own is weighed.
//!
//! The beliefs say what is true. A learner that wants to act on one hands in
//! a [`Proposal`], and [`State::decide`] answers with one [`Verdict`]: make
//! the change, offer it, wait, or never. Every decider gets the same terms in
//! the same order, one shared daily budget and one log of what was decided
//! and why.
//!
//! Three guards live here:
//!
//! - Shadow: a rule may not act until the user has said yes to its offer
//!   [`SHADOW_PASSES`] times in a row. Until then it only offers.
//! - The dial: each [`Area`] is set to watch, offer or act.
//! - The watchdog: [`WATCH_UNDOS`] undos inside [`WATCH_WINDOW_MS`] pause all
//!   acting for [`PAUSE_MS`] and name the changes to put back.
//!
//! This only narrows. An `Act` here still goes through the caller's own gate
//! (the harness for a tool step, auto setup's store for a setting), and a
//! `hard` proposal can never come out as `Act`.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::ladder::{step, Step, Undo, ACT_AT};
use super::score::{Board, Trend};
use super::signal::Subject;
use super::store;

pub const FILE: &str = "decisions.json";
/// Changes the app may make on its own in one day, across every area.
pub const ACTS_PER_DAY: u32 = 5;
/// Yes answers in a row a rule needs before it may act.
pub const SHADOW_PASSES: u32 = 3;
/// Undos of one rule's changes that turn the rule off.
pub const UNDOS_TURN_OFF: u32 = 2;
/// How long a rule rests after the user says no to its offer.
pub const REST_MS: u64 = 30 * DAY_MS;
/// Undos inside [`WATCH_WINDOW_MS`] that trip the watchdog.
pub const WATCH_UNDOS: usize = 2;
pub const WATCH_WINDOW_MS: u64 = DAY_MS;
/// How long the watchdog holds acting back.
pub const PAUSE_MS: u64 = 3 * DAY_MS;
/// Decisions kept in the log. One more drops the oldest.
pub const LOG_CAP: usize = 200;
/// Rules kept. One more drops the one decided longest ago.
pub const RULE_CAP: usize = 500;
/// Areas whose offers have no card of their own, so they are answered from
/// the list of decisions (`/learned yes <id>`, or the page's buttons).
pub const PAGE_ANSWERS: [Area; 1] = [Area::Router];
/// An offer nobody weighed again for this long is gone, not waiting.
pub const ASK_FRESH_MS: u64 = 7 * DAY_MS;
const HOUR_MS: u64 = 60 * 60 * 1_000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// A part of the app that can change something on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Area {
    Settings,
    Skills,
    Router,
    LocalAi,
    Proactive,
    Chips,
}

impl Area {
    pub const ALL: [Area; 6] = [
        Area::Settings,
        Area::Skills,
        Area::Router,
        Area::LocalAi,
        Area::Proactive,
        Area::Chips,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Skills => "skills",
            Self::Router => "router",
            Self::LocalAi => "local-ai",
            Self::Proactive => "proactive",
            Self::Chips => "chips",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.as_str().eq_ignore_ascii_case(text))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Skills => "Skills",
            Self::Router => "Model choice",
            Self::LocalAi => "Local AI",
            Self::Proactive => "Doing things for you",
            Self::Chips => "Quick chips",
        }
    }
}

/// How far an area may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dial {
    /// Keep learning, show nothing.
    Watch,
    /// Offer changes, never make one.
    Offer,
    /// Make a change when every term holds.
    #[default]
    Act,
}

impl Dial {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Watch => "watch",
            Self::Offer => "offer",
            Self::Act => "act",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Watch, Self::Offer, Self::Act]
            .into_iter()
            .find(|d| d.as_str().eq_ignore_ascii_case(text))
    }
}

/// Something the user wants from the app. Habits say what the user does;
/// goals say what they are after, and settle a tie between two likely
/// changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    Cheapest,
    Fastest,
    Quiet,
    BestQuality,
}

impl Goal {
    pub const ALL: [Goal; 4] = [
        Goal::Cheapest,
        Goal::Fastest,
        Goal::Quiet,
        Goal::BestQuality,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cheapest => "cheapest",
            Self::Fastest => "fastest",
            Self::Quiet => "quiet",
            Self::BestQuality => "best-quality",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|g| g.as_str().eq_ignore_ascii_case(text))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cheapest => "Lowest cost",
            Self::Fastest => "Fastest answers",
            Self::Quiet => "Fewest interruptions",
            Self::BestQuality => "Best quality",
        }
    }
}

/// How much the user's first goal lifts a proposal that serves it. Each
/// later goal lifts half as much as the one before.
pub const GOAL_LIFT: f32 = 0.5;

/// One change a learner would like to make.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub area: Area,
    /// The kind of change, as an id (`rule:settings/text-size`). Shadow
    /// passes, undos and rests are counted per rule.
    pub rule: Subject,
    pub confidence: f32,
    /// Sightings behind the belief, after fading.
    pub evidence: f32,
    pub undo: Undo,
    /// How much it helps, 0 to 1. Ranks proposals against each other.
    pub value: f32,
    /// It deletes, spends, sends something off the PC, or touches a
    /// permission or a sign-in. Always asks.
    pub hard: bool,
    /// The goal this change serves, if it serves one.
    pub helps: Option<Goal>,
    /// The goal this change works against, if any.
    pub hurts: Option<Goal>,
    /// The change has had its trial another way: the learner tried it on a
    /// share of real work and it held (the router's canary), or it comes
    /// from a built-in rule that reads the PC (auto setup). It does not
    /// wait for three yes answers first.
    pub tested: bool,
}

/// What is going on right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Situation {
    pub quiet: bool,
    pub busy: bool,
    pub halted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Make the change and say so.
    Act,
    /// Put it in front of the user.
    Offer,
    /// Not now. Ask again later.
    Wait,
    /// This rule is off.
    Never,
}

/// The first term that settled the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Every term held.
    Sure,
    TurnedOff,
    DialWatch,
    Resting,
    NotSureYet,
    AlwaysAsks,
    NoUndo,
    SureEnoughToOffer,
    DialOffer,
    Slipped,
    Halted,
    Quiet,
    Busy,
    Paused,
    Shadow,
    Budget,
    /// The user answered its offer with a yes.
    YouSaidYes,
    /// A deliberate experiment ([`super::experiment`]).
    Trying,
}

impl Reason {
    /// The reason as the user reads it.
    pub fn why(self) -> &'static str {
        match self {
            Self::Sure => "It was sure, you said yes to this before, and it can be undone.",
            Self::TurnedOff => "You undid this twice, so it stopped.",
            Self::DialWatch => "This area is set to watch only.",
            Self::Resting => "You said no to this, so it waits a month.",
            Self::NotSureYet => "It hasn't seen this often enough yet.",
            Self::AlwaysAsks => {
                "It deletes, spends, sends or changes a permission, so it always asks."
            }
            Self::NoUndo => "It can't be undone, so it asks.",
            Self::SureEnoughToOffer => "It's sure enough to offer, not to do it.",
            Self::DialOffer => "This area is set to offer only.",
            Self::Slipped => "Its changes went worse lately, so this area asks for a month.",
            Self::Halted => "Halt is on.",
            Self::Quiet => "It's quiet hours.",
            Self::Busy => "You're busy right now.",
            Self::Paused => "Too much was undone lately, so it asks first for a few days.",
            Self::Shadow => "It's new at this, so it asks until you've said yes three times.",
            Self::Budget => "It already made 5 changes on its own today.",
            Self::YouSaidYes => "You said yes to this.",
            Self::Trying => "It wasn't sure, so it showed this once to see if you want it.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub at_ms: u64,
    pub area: Area,
    pub rule: Subject,
    pub verdict: Verdict,
    pub reason: Reason,
}

/// What became of an offer or of a change the app made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Yes to an offer.
    Accepted,
    /// No to an offer.
    Declined,
    /// A change the app made was left in place.
    Kept,
    /// A change the app made was undone.
    Undone,
    /// A change the app made went worse and the app took it back itself.
    /// It counts against the area's score, not as the user's undo.
    RolledBack,
}

/// The watchdog tripped: acting is paused, and these rules' changes from
/// the last day should be put back, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    pub paused_until_ms: u64,
    pub put_back: Vec<Subject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct Rule {
    /// Yes answers in a row.
    passes: u32,
    acted: u32,
    kept: u32,
    undone: u32,
    resting_until_ms: u64,
    last_ms: u64,
    /// Where its proposals come from, so its outcomes reach the scoreboard.
    area: Option<Area>,
    /// The last verdict logged, so the same answer isn't logged twice.
    last: Option<(Verdict, Reason)>,
    /// The user said yes to its offer: its next proposal goes through once.
    #[serde(default)]
    yes: bool,
}

/// Everything the decision engine remembers. One small file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    dials: BTreeMap<Area, Dial>,
    rules: BTreeMap<Subject, Rule>,
    /// Signed local-day number (days since Unix epoch in local time). The
    /// daily budget resets when this advances at local midnight. Traveling
    /// west or a clock step backward does not reset again until the stored
    /// day is surpassed. Legacy files stored a UTC day here; see
    /// [`Self::ensure_local_budget_day`].
    day: i64,
    acts_today: u32,
    /// True once `day` is a local-day number. Missing on older files.
    #[serde(default)]
    budget_local: bool,
    paused_until_ms: u64,
    /// Changes the app made in the last day: when, and by which rule.
    recent_acts: VecDeque<(u64, Subject)>,
    recent_undos: VecDeque<u64>,
    log: VecDeque<Decision>,
    score: Board,
    /// What matters most to the user, first to last. Theirs, like the dials.
    goals: Vec<Goal>,
    /// What was tried on purpose, and when ([`super::experiment`]).
    tries: super::experiment::Tries,
}

impl State {
    pub fn dial(&self, area: Area) -> Dial {
        self.dials.get(&area).copied().unwrap_or_default()
    }

    pub fn set_dial(&mut self, area: Area, dial: Dial) {
        self.dials.insert(area, dial);
    }

    /// The log, oldest first.
    pub fn log(&self) -> impl DoubleEndedIterator<Item = &Decision> {
        self.log.iter()
    }

    pub fn paused(&self, now_ms: u64) -> bool {
        now_ms < self.paused_until_ms
    }

    /// Forgets every rule, count and log line. The dials are the user's own
    /// settings and stay.
    pub fn forget_learned(&mut self) {
        *self = Self {
            dials: std::mem::take(&mut self.dials),
            goals: std::mem::take(&mut self.goals),
            ..Self::default()
        };
    }

    /// The user handed this kind of change back to the app: its undos and
    /// its rest are forgotten, so it may be weighed afresh.
    pub fn forgive(&mut self, rule: &Subject) {
        self.rules.remove(rule);
    }

    /// The user's "carry on" after a watchdog pause.
    pub fn resume(&mut self) {
        self.paused_until_ms = 0;
        self.recent_undos.clear();
        self.score.resume();
    }

    /// What matters most to the user, first to last.
    pub fn goals(&self) -> &[Goal] {
        &self.goals
    }

    /// Sets the goals in the user's order. A goal named twice counts once.
    pub fn set_goals(&mut self, goals: &[Goal]) {
        self.goals.clear();
        for goal in goals {
            if !self.goals.contains(goal) {
                self.goals.push(*goal);
            }
        }
    }

    /// How much `goal` moves a proposal's worth: the first goal by
    /// [`GOAL_LIFT`], each later one by half the one before, none if the
    /// user didn't name it.
    fn pull(&self, goal: Option<Goal>) -> f32 {
        goal.and_then(|g| self.goals.iter().position(|have| *have == g))
            .map_or(0.0, |at| GOAL_LIFT / (1u32 << at) as f32)
    }

    /// A proposal's place in the queue for the day's budget: how much it
    /// helps and how sure it is, lifted by a goal it serves and lowered by
    /// one it works against.
    pub fn worth(&self, p: &Proposal) -> f32 {
        let base = p.value.clamp(0.0, 1.0) * p.confidence.clamp(0.0, 1.0);
        base * (1.0 + self.pull(p.helps) - self.pull(p.hurts)).max(0.0)
    }

    /// The scoreboard: how each area's decisions went, week by week.
    pub fn score(&self) -> &Board {
        &self.score
    }

    /// Signed local-day number for `now_ms` at the hub's UTC offset.
    pub fn local_budget_day(now_ms: u64) -> i64 {
        super::hub::local_day(now_ms)
    }

    /// Migrate a legacy UTC-day budget onto local days without granting an
    /// extra budget on upgrade. Idempotent once [`Self::budget_local`] is set.
    pub fn ensure_local_budget_day(&mut self, now_ms: u64, offset_min: i32) {
        if self.budget_local {
            return;
        }
        let utc_today = (now_ms / DAY_MS) as i64;
        let local_today = {
            let local_min = (now_ms / 60_000) as i64 + i64::from(offset_min);
            local_min.div_euclid(1440)
        };
        let stored = self.day;
        if stored == utc_today {
            // Same UTC day that held the budget → keep the count on today's
            // local day.
            self.day = local_today;
        } else if stored + 1 == utc_today {
            // UTC rolled; keep acts only when that UTC day still maps to
            // today's local calendar day (evening west of UTC).
            let old_mid_ms = (stored as u64)
                .saturating_mul(DAY_MS)
                .saturating_add(12 * HOUR_MS);
            let old_local = {
                let local_min = (old_mid_ms / 60_000) as i64 + i64::from(offset_min);
                local_min.div_euclid(1440)
            };
            if old_local == local_today {
                self.day = local_today;
            } else {
                self.day = local_today;
                self.acts_today = 0;
            }
        } else {
            self.day = local_today;
            self.acts_today = 0;
        }
        self.budget_local = true;
    }

    /// Roll the daily budget forward at local midnight. A clock or timezone
    /// step that moves local time backward does not reset again.
    fn roll_budget_day(&mut self, now_ms: u64) {
        self.ensure_local_budget_day(now_ms, super::hub::utc_offset_min());
        let today = Self::local_budget_day(now_ms);
        if today > self.day {
            self.day = today;
            self.acts_today = 0;
        }
    }

    /// Changes left today (local calendar day).
    pub fn budget_left(&self, now_ms: u64) -> u32 {
        let today = Self::local_budget_day(now_ms);
        let used = if self.budget_local && self.day == today {
            self.acts_today
        } else if !self.budget_local && self.day == (now_ms / DAY_MS) as i64 {
            // Pre-migration path for callers that have not loaded through
            // [`Self::ensure_local_budget_day`] yet.
            self.acts_today
        } else if self.budget_local && today < self.day {
            // Clock moved west: still the same budget period.
            self.acts_today
        } else {
            0
        };
        ACTS_PER_DAY.saturating_sub(used)
    }

    /// Whether `rule` has earned the right to act.
    /// Whether `rule` may be today's experiment in `area`: the dial is on
    /// act, nothing holds the app back, the rule isn't resting or off, and
    /// the day's one try is free or already this rule's.
    pub fn try_once(&mut self, area: Area, rule: &Subject, now: Situation, now_ms: u64) -> bool {
        let held = self
            .rules
            .get(rule)
            .is_some_and(|r| r.undone >= UNDOS_TURN_OFF || now_ms < r.resting_until_ms);
        let clear = self.dial(area) == Dial::Act
            && !held
            && !(now.halted || now.quiet || now.busy)
            && !self.paused(now_ms)
            && !self.score.resting(area, now_ms);
        let before = self.tries.at(rule);
        let trying = self.tries.allow(rule, clear, now_ms);
        // The day's try is written down once, when it starts.
        if trying && self.tries.at(rule) != before {
            self.log.push_back(Decision {
                at_ms: now_ms,
                area,
                rule: rule.clone(),
                verdict: Verdict::Offer,
                reason: Reason::Trying,
            });
            while self.log.len() > LOG_CAP {
                self.log.pop_front();
            }
        }
        trying
    }

    /// Offers waiting for a yes or a no on the list of decisions: the rule
    /// and why it asked, in rule order. Only [`PAGE_ANSWERS`] areas, and
    /// only offers weighed inside [`ASK_FRESH_MS`].
    pub fn asks(&self, now_ms: u64) -> Vec<(Subject, Reason)> {
        self.rules
            .iter()
            .filter(|(_, r)| {
                !r.yes
                    && r.area.is_some_and(|a| PAGE_ANSWERS.contains(&a))
                    && now_ms >= r.resting_until_ms
                    && now_ms.saturating_sub(r.last_ms) < ASK_FRESH_MS
            })
            .filter_map(|(key, r)| match r.last {
                Some((Verdict::Offer, reason)) => Some((key.clone(), reason)),
                _ => None,
            })
            .collect()
    }

    /// The user's answer to a waiting offer. A yes lets the rule's next
    /// proposal through once and counts as a yes answer; a no rests the rule.
    /// False when nothing is waiting under `rule`.
    pub fn answer(&mut self, rule: &Subject, yes: bool, now_ms: u64) -> bool {
        if !self.asks(now_ms).iter().any(|(key, _)| key == rule) {
            return false;
        }
        let outcome = if yes {
            Outcome::Accepted
        } else {
            Outcome::Declined
        };
        self.outcome(rule, outcome, now_ms);
        if let Some(r) = self.rules.get_mut(rule) {
            r.yes = yes;
            if !yes {
                r.last = None;
            }
        }
        true
    }

    pub fn graduated(&self, rule: &Subject) -> bool {
        self.rules
            .get(rule)
            .is_some_and(|r| r.passes >= SHADOW_PASSES)
    }

    fn settle(&self, p: &Proposal, now: Situation, now_ms: u64) -> (Verdict, Reason) {
        let rule = self.rules.get(&p.rule);
        if rule.is_some_and(|r| r.undone >= UNDOS_TURN_OFF) {
            return (Verdict::Never, Reason::TurnedOff);
        }
        // The user's own yes to this offer. Halt still stops it, and the
        // always-ask list is answered where it is asked, never from here.
        if rule.is_some_and(|r| r.yes) && !p.hard && !now.halted {
            return (Verdict::Act, Reason::YouSaidYes);
        }
        let dial = self.dial(p.area);
        if dial == Dial::Watch {
            return (Verdict::Wait, Reason::DialWatch);
        }
        if rule.is_some_and(|r| now_ms < r.resting_until_ms) {
            return (Verdict::Wait, Reason::Resting);
        }
        let undo = if p.hard { Undo::Never } else { p.undo };
        match step(p.confidence, p.evidence, undo) {
            Step::Watch => return (Verdict::Wait, Reason::NotSureYet),
            Step::Suggest if p.hard => return (Verdict::Offer, Reason::AlwaysAsks),
            Step::Suggest if undo == Undo::Never && p.confidence >= ACT_AT => {
                return (Verdict::Offer, Reason::NoUndo)
            }
            Step::Suggest => return (Verdict::Offer, Reason::SureEnoughToOffer),
            Step::Act => {}
        }
        let held = [
            (dial == Dial::Offer, Verdict::Offer, Reason::DialOffer),
            (
                self.score.resting(p.area, now_ms),
                Verdict::Offer,
                Reason::Slipped,
            ),
            (now.halted, Verdict::Wait, Reason::Halted),
            (now.quiet, Verdict::Wait, Reason::Quiet),
            (now.busy, Verdict::Wait, Reason::Busy),
            (self.paused(now_ms), Verdict::Offer, Reason::Paused),
            (
                !p.tested && !self.graduated(&p.rule),
                Verdict::Offer,
                Reason::Shadow,
            ),
            (
                self.budget_left(now_ms) == 0,
                Verdict::Offer,
                Reason::Budget,
            ),
        ];
        held.into_iter()
            .find(|(on, _, _)| *on)
            .map_or((Verdict::Act, Reason::Sure), |(_, v, r)| (v, r))
    }

    /// Whether this habit chip already took its place in the row today. Each
    /// new row weighs it again, but that is still the same one change.
    fn shown_today(&self, p: &Proposal, now_ms: u64) -> bool {
        let today = Self::local_budget_day(now_ms);
        p.area == Area::Chips
            && self
                .recent_acts
                .iter()
                .any(|(at, rule)| *rule == p.rule && Self::local_budget_day(*at) == today)
    }

    /// Weighs one proposal. An `Act` spends one of the day's changes; a habit
    /// chip spends it once a day, however many rows show it.
    pub fn decide(&mut self, p: &Proposal, now: Situation, now_ms: u64) -> Decision {
        self.score.check(p.area, now_ms);
        let (verdict, reason) = self.settle(p, now, now_ms);
        let phase = super::calibration::cached_state("decide", p.area.as_str()).phase();
        let (verdict, reason) = super::invariants::enforce_decision(p, verdict, reason, phase);
        if !self.rules.contains_key(&p.rule) && self.rules.len() >= RULE_CAP {
            let oldest = self
                .rules
                .iter()
                .min_by_key(|(_, r)| r.last_ms)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                self.rules.remove(&key);
            }
        }
        let again = verdict == Verdict::Act && self.shown_today(p, now_ms);
        if verdict == Verdict::Act {
            self.roll_budget_day(now_ms);
        }
        let rule = self.rules.entry(p.rule.clone()).or_default();
        rule.last_ms = now_ms;
        rule.area = Some(p.area);
        let decision = Decision {
            at_ms: now_ms,
            area: p.area,
            rule: p.rule.clone(),
            verdict,
            reason,
        };
        if verdict == Verdict::Act {
            rule.yes = false;
        }
        if verdict == Verdict::Act && !again {
            rule.acted += 1;
            // The day's budget is for changes the app made on its own.
            if reason != Reason::YouSaidYes {
                self.acts_today += 1;
            }
            self.recent_acts.push_back((now_ms, p.rule.clone()));
        }
        // An act is logged every time; any other answer only when it changes.
        if (verdict == Verdict::Act && !again) || rule.last != Some((verdict, reason)) {
            rule.last = Some((verdict, reason));
            self.log.push_back(decision.clone());
            while self.log.len() > LOG_CAP {
                self.log.pop_front();
            }
        }
        if super::events::started() {
            let ctx = super::hub::context();
            let ctx_hash = ctx.context_hash();
            let rule_hash = super::events::hash_subject("rule", p.rule.as_str());
            let did = format!("decide:{rule_hash}:{now_ms}");
            let model_p = if p.confidence.is_finite() {
                f64::from(p.confidence.clamp(0.0, 1.0))
            } else {
                0.0
            };
            let action = match verdict {
                Verdict::Act => "act",
                Verdict::Offer => "offer",
                Verdict::Wait => "wait",
                Verdict::Never => "never",
            };
            super::events::log_shadow(super::events::ShadowEntry {
                at_ms: now_ms,
                name: format!("decide:{}", p.area.as_str()),
                rule_choice: action.to_string(),
                model_choice: if model_p >= f64::from(ACT_AT) {
                    "act"
                } else {
                    "offer"
                }
                .to_string(),
                model_p,
                actual: None,
                correlation_id: did.clone(),
                feature_schema_ver: super::events::CONTEXT_SCHEMA_VERSION,
                context_hash: ctx_hash,
            });
            let rec = super::events::DecisionRecord::new(
                did,
                now_ms,
                "decide",
                1,
                action,
                vec!["act".into(), "offer".into(), "wait".into(), "never".into()],
                None,
                false,
                ctx_hash,
                super::events::CONTEXT_SCHEMA_VERSION,
                format!(
                    r#"{{"area":"{}","tested":{},"hard":{}}}"#,
                    p.area.as_str(),
                    p.tested,
                    p.hard
                ),
                vec![super::events::ShadowPick {
                    learner: format!("decide:{}", p.area.as_str()),
                    action: action.to_string(),
                    p: model_p,
                }],
                super::events::EligibilityFlags {
                    guard: p.hard || p.undo == Undo::Never,
                    holdout: false,
                    privacy_stage: 0,
                },
                super::hub::recording_generation().unwrap_or(0),
                matches!(verdict, Verdict::Act | Verdict::Offer),
                None,
            );
            super::events::record_decision(rec);
        }
        self.trim(now_ms);
        decision
    }

    /// Weighs several proposals, the most helpful first, so the day's budget
    /// goes to the best of them. Answers come back in that order.
    pub fn decide_all(
        &mut self,
        mut proposals: Vec<Proposal>,
        now: Situation,
        now_ms: u64,
    ) -> Vec<Decision> {
        proposals.sort_by(|a, b| {
            self.worth(b)
                .total_cmp(&self.worth(a))
                .then_with(|| a.rule.cmp(&b.rule))
        });
        proposals
            .iter()
            .map(|p| self.decide(p, now, now_ms))
            .collect()
    }

    /// Takes in what became of an offer or a change. An undo that trips the
    /// watchdog returns the [`Alarm`].
    pub fn outcome(&mut self, rule: &Subject, outcome: Outcome, now_ms: u64) -> Option<Alarm> {
        self.trim(now_ms);
        let r = self.rules.entry(rule.clone()).or_default();
        r.last_ms = now_ms;
        if let Some(area) = r.area {
            let good = matches!(outcome, Outcome::Accepted | Outcome::Kept);
            self.score.note(area, good, now_ms);
        }
        match outcome {
            Outcome::Accepted => r.passes += 1,
            Outcome::Declined => {
                r.passes = 0;
                r.resting_until_ms = now_ms + REST_MS;
            }
            Outcome::Kept => r.kept += 1,
            Outcome::RolledBack => r.passes = 0,
            Outcome::Undone => {
                r.undone += 1;
                r.passes = 0;
                self.recent_acts.retain(|(_, key)| key != rule);
                self.recent_undos.push_back(now_ms);
                if self.recent_undos.len() >= WATCH_UNDOS && !self.paused(now_ms) {
                    self.paused_until_ms = now_ms + PAUSE_MS;
                    return Some(Alarm {
                        paused_until_ms: self.paused_until_ms,
                        put_back: self
                            .recent_acts
                            .iter()
                            .rev()
                            .map(|(_, key)| key.clone())
                            .collect(),
                    });
                }
            }
        }
        None
    }

    fn trim(&mut self, now_ms: u64) {
        let fresh = |at: u64| now_ms.saturating_sub(at) < WATCH_WINDOW_MS;
        self.recent_acts.retain(|(at, _)| fresh(*at));
        self.recent_undos.retain(|at| fresh(*at));
    }
}

fn read_file(config_dir: &Path) -> State {
    std::fs::read_to_string(store::dir(config_dir).join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The saved state. A missing or unreadable file reads as new. Legacy UTC
/// day numbers are mapped to local days in memory; the first
/// [`with_state`] persists that migration.
pub fn load(config_dir: &Path) -> State {
    let mut state = read_file(config_dir);
    state.ensure_local_budget_day(crate::now_ms(), super::hub::utc_offset_min());
    state
}

/// Reads the state, runs `change` on it and writes it back when it changed,
/// all under the engine's lock, so two apps on one folder share one budget.
pub fn with_state<R>(config_dir: &Path, change: impl FnOnce(&mut State) -> R) -> R {
    let _lock = store::hold_lock(config_dir);
    let mut state = read_file(config_dir);
    let before = state.clone();
    state.ensure_local_budget_day(crate::now_ms(), super::hub::utc_offset_min());
    let out = change(&mut state);
    if state != before {
        if let Ok(text) = serde_json::to_string(&state) {
            // A full disk must not stall the caller: it already has its answer.
            let _ = crate::pulse_writer::write_atomic(&store::dir(config_dir).join(FILE), &text);
        }
    }
    out
}

/// Puts `state` in place of the saved one, under the engine's lock. Unlike
/// [`with_state`] it says when the write did not land: the caller is
/// replacing everything it holds and has to know.
pub fn replace(config_dir: &Path, state: &State) -> Result<(), String> {
    let _lock = store::hold_lock(config_dir);
    let text = serde_json::to_string(state).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&store::dir(config_dir).join(FILE), &text)
}

pub const NO_DECISIONS: &str =
    "No decisions yet. They show up here once the app has something it could change for you.";
pub const NO_GOALS: &str = "Nothing set. Name what matters with `/learned goals`.";
pub const GOALS_USAGE: &str = "Use `/learned goals <goal> [<goal> ...]`, first is most important, or `/learned goals none`. Goals: cheapest, fastest, quiet, best-quality.";
pub const ANSWER_USAGE: &str = "Answer with `/learned yes <id>` or `/learned no <id>`.";
pub const YES_SAID: &str = "Yes noted. The change goes in the next time the app looks at it.";
pub const NO_SAID: &str = "No noted. It won't ask about this again for a month.";
pub const NO_ASK: &str =
    "Nothing is waiting for an answer under that id. See `/learned decisions`.";
pub const TRUST_USAGE: &str = "Use `/learned trust <area> <watch|offer|act>`. Areas: settings, skills, router, local-ai, proactive, chips.";

pub(super) fn verdict_words(v: Verdict) -> &'static str {
    match v {
        Verdict::Act => "Did it",
        Verdict::Offer => "Asked",
        Verdict::Wait => "Held back",
        Verdict::Never => "Stopped",
    }
}

/// One line per area that has a score: the share of its offers and changes
/// that went the user's way in the last four weeks, and how that moved.
pub fn score_lines(state: &State, now_ms: u64) -> Vec<String> {
    Area::ALL
        .into_iter()
        .filter_map(|area| {
            let score = state.score.score(area, now_ms);
            let now = score.now?;
            let was = match (score.trend, score.before) {
                (Trend::TooEarly, _) | (_, None) => String::new(),
                (Trend::Better, Some(b)) => format!(", up from {b}%"),
                (Trend::Worse, Some(b)) => format!(", down from {b}%"),
                (Trend::Steady, Some(b)) => format!(", about the same as before ({b}%)"),
            };
            Some(format!("{}: {now}% went your way{was}", area.label()))
        })
        .collect()
}

/// The dials and the newest decisions as Markdown, for the cabin's chat.
pub fn text(state: &State, now_ms: u64) -> String {
    let mut out = String::from("**How far each area may go**\n");
    for area in Area::ALL {
        out.push_str(&format!(
            "- {}: {} `{}`\n",
            area.label(),
            state.dial(area).as_str(),
            area.as_str()
        ));
    }
    out.push_str("\n**What matters most to you**\n");
    if state.goals.is_empty() {
        out.push_str(NO_GOALS);
        out.push('\n');
    }
    for (at, goal) in state.goals.iter().enumerate() {
        out.push_str(&format!(
            "{}. {} `{}`\n",
            at + 1,
            goal.label(),
            goal.as_str()
        ));
    }
    if state.paused(now_ms) {
        out.push_str("\nToo much was undone lately, so everything asks first for now.\n");
    }
    let scored = score_lines(state, now_ms);
    if !scored.is_empty() {
        out.push_str("\n**The last four weeks**\n");
        for line in &scored {
            out.push_str(&format!("- {line}\n"));
        }
    }
    let asks = state.asks(now_ms);
    if !asks.is_empty() {
        out.push_str("\n**Waiting for your yes**\n");
        for (rule, reason) in &asks {
            out.push_str(&format!("- {} `{}`\n", reason.why(), rule.as_str()));
        }
        out.push_str(ANSWER_USAGE);
        out.push('\n');
    }
    out.push_str("\n**Latest decisions**\n");
    if state.log.is_empty() {
        out.push_str(NO_DECISIONS);
        out.push('\n');
    }
    for d in state.log.iter().rev().take(15) {
        out.push_str(&format!(
            "- {}: {} `{}`\n",
            verdict_words(d.verdict),
            d.reason.why(),
            d.rule.as_str()
        ));
    }
    out.push('\n');
    out.push_str(TRUST_USAGE);
    out
}
