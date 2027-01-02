//! Beliefs: what the app holds to be true, with how sure it is.
//!
//! A belief is a pair of counters (how often something went for and against
//! its subject) or a running average of a number the app measured. Both
//! update in constant time. Counts fade by half every [`HALF_LIFE_MS`], worked
//! out from the time of the last update, so an old habit loses weight without
//! a timer.
//!
//! A habit can also flip overnight, and a 30-day fade is too slow for that.
//! A belief with at least [`BREAK_MIN_EVIDENCE`] behind it counts votes in a
//! row against the side it leans to; at [`BREAK_RUN`] of them the old side
//! keeps only [`BREAK_KEEP`] of its count, so the new habit shows at once.
//!
//! A signal can arrive late: a queue, a second app on the folder, a log read
//! after the fact. It counts for what it would be worth now had it come on
//! time, and it never moves the belief's clock back.
//!
//! Confidence is the lower end of the Wilson interval on the side the counts
//! lean to: twelve of twelve gives 0.82, three of three gives 0.53, and six
//! against six gives 0.29.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::signal::{Kind, Signal, Subject};

/// Counts are worth half after this long without a refresh.
pub const HALF_LIFE_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
/// Beliefs kept. One more drops the weakest.
pub const BELIEF_CAP: usize = 2_000;
/// z² for a 95% one-sided interval (z = 1.645).
const Z2: f32 = 2.706;
/// z² for a 95% two-sided interval (z = 1.96).
pub const WILSON_Z2_95_TWO_SIDED: f32 = 3.8416;

/// Lower end of the Wilson score interval for `yes` successes out of `total`
/// trials with squared critical value `z2`. Returns `0.0` when there are no
/// positive trials.
pub fn wilson_lower_bound_z2(yes: f32, total: f32, z2: f32) -> f32 {
    if total <= 0.0 || yes <= 0.0 {
        return 0.0;
    }
    let p = (yes / total).clamp(0.0, 1.0);
    let centre = p + z2 / (2.0 * total);
    let spread = (z2 * (p * (1.0 - p) / total + z2 / (4.0 * total * total))).sqrt();
    ((centre - spread) / (1.0 + z2 / total)).clamp(0.0, 1.0)
}
/// Evidence a belief needs before a run against it counts as a break.
pub const BREAK_MIN_EVIDENCE: f32 = 6.0;
/// Votes in a row against the lean that make a break.
pub const BREAK_RUN: u8 = 4;
/// The share of its count the old side keeps after a break.
pub const BREAK_KEEP: f32 = 0.25;
/// A vote or a sample that weighs less than this counts for nothing.
pub const MIN_WEIGHT: f32 = 0.01;
/// Node revisions a belief remembers having counted. One more drops the
/// oldest.
pub const SEEN_MAX: usize = 16;
/// The evidence a pinned belief reads as: enough for every rung of the ladder.
pub const PINNED_EVIDENCE: f32 = 100.0;

fn fade(from_ms: u64, to_ms: u64) -> f32 {
    let dt = to_ms.saturating_sub(from_ms);
    0.5f64.powf(dt as f64 / HALF_LIFE_MS as f64) as f32
}

/// What a belief counts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// How often it went for (`yes`) and against (`no`) the subject.
    Rate { yes: f32, no: f32 },
    /// The running average of a measured number over `n` samples.
    Level { mean: f32, n: f32 },
}

/// Whether the user has overruled the belief.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Live,
    /// The user forgot it at `at_ms`. Signals from before then never count
    /// again; later ones start it fresh.
    Forgotten {
        at_ms: u64,
    },
    /// The user said it is wrong. It never learns and never acts again.
    Wrong,
    /// The user said it is always so. Nothing counts against it and it
    /// never fades, until the user forgets it or marks it wrong.
    Pinned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Belief {
    pub shape: Shape,
    pub first_ms: u64,
    pub last_ms: u64,
    /// The learner that wrote it, e.g. `signals`.
    pub source: String,
    pub standing: Standing,
    /// Votes in a row against the side it leans to.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub against: u8,
    /// When the user last forgot this line, 0 for never. It outlives the
    /// fresh start after a Forget, so a late signal from before it still
    /// counts for nothing.
    #[serde(default, skip_serializing_if = "is_never")]
    pub forgotten_ms: u64,
    /// The node revisions ([`Signal::rev`]) already counted here, oldest
    /// first. A Forget keeps them: the same card seen again is not news.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<u32>,
}

fn is_never(at_ms: &u64) -> bool {
    *at_ms == 0
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

impl Belief {
    fn new(shape: Shape, at_ms: u64, source: &str) -> Self {
        Self {
            shape,
            first_ms: at_ms,
            last_ms: at_ms,
            source: source.to_string(),
            standing: Standing::Live,
            against: 0,
            forgotten_ms: 0,
            seen: Vec::new(),
        }
    }

    fn live(&self) -> bool {
        matches!(self.standing, Standing::Live | Standing::Pinned)
    }

    fn pinned(&self) -> bool {
        self.standing == Standing::Pinned
    }

    /// How much evidence stands behind it at `now_ms`, after fading.
    pub fn evidence(&self, now_ms: u64) -> f32 {
        if !self.live() {
            return 0.0;
        }
        if self.pinned() {
            return PINNED_EVIDENCE;
        }
        let raw = match self.shape {
            Shape::Rate { yes, no } => yes + no,
            Shape::Level { n, .. } => n,
        };
        raw * fade(self.last_ms, now_ms)
    }

    /// The share of the evidence that went for the subject. `None` for a
    /// level, and when there is no evidence.
    pub fn rate(&self) -> Option<f32> {
        match self.shape {
            Shape::Rate { .. } if self.pinned() => Some(1.0),
            Shape::Rate { yes, no } if self.live() && yes + no > 0.0 => Some(yes / (yes + no)),
            _ => None,
        }
    }

    /// The measured average. `None` for a rate.
    pub fn level(&self) -> Option<f32> {
        match self.shape {
            Shape::Level { mean, n } if self.live() && n > 0.0 => Some(mean),
            _ => None,
        }
    }

    /// Whether the evidence leans for the subject. `None` when it has none,
    /// or for a level.
    pub fn leans_yes(&self) -> Option<bool> {
        self.rate().map(|r| r >= 0.5)
    }

    /// 0 to 1: how sure the app is of the side the belief leans to (for a
    /// level, of the average) at `now_ms`.
    pub fn confidence(&self, now_ms: u64) -> f32 {
        if self.pinned() {
            return 1.0;
        }
        let n = self.evidence(now_ms);
        if n <= 0.0 {
            return 0.0;
        }
        let p = match self.rate() {
            Some(r) => r.max(1.0 - r),
            None => 1.0,
        };
        wilson_lower_bound_z2(p * n, n, Z2)
    }

    /// Fades the counts up to `at_ms`. A signal older than the last update
    /// fades nothing here (its own weight fades, [`Beliefs::weight_now`]) and
    /// does not move the clock back.
    fn advance(&mut self, at_ms: u64) {
        if at_ms <= self.last_ms {
            return;
        }
        let f = fade(self.last_ms, at_ms);
        match &mut self.shape {
            Shape::Rate { yes, no } => {
                *yes *= f;
                *no *= f;
            }
            Shape::Level { n, .. } => *n *= f,
        }
        self.last_ms = at_ms;
    }
}

/// Every belief, by subject.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Beliefs {
    map: BTreeMap<Subject, Belief>,
    /// When the user last forgot everything, 0 for never. Kept in its own
    /// file ([`super::store::forgotten_at`]), not with the lines.
    #[serde(skip)]
    forgotten_ms: u64,
}

impl Beliefs {
    /// Ignore every signal from `at_ms` or before: the user forgot
    /// everything then.
    pub fn forget_before(&mut self, at_ms: u64) {
        self.forgotten_ms = self.forgotten_ms.max(at_ms);
    }

    /// Whether a signal from `at_ms` is from before the last Forget
    /// everything.
    pub fn predates_forget(&self, at_ms: u64) -> bool {
        self.forgotten_ms > 0 && at_ms <= self.forgotten_ms
    }

    /// Forget all learned beliefs while preserving user `Pinned` and `Wrong`
    /// rules. Signals from `at_ms` or before never count again.
    pub fn forget_learned_keep_pins(&mut self, at_ms: u64) {
        self.forgotten_ms = self.forgotten_ms.max(at_ms);
        self.map
            .retain(|_, b| matches!(b.standing, Standing::Pinned | Standing::Wrong));
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, key: &Subject) -> Option<&Belief> {
        self.map.get(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Subject, &Belief)> {
        self.map.iter()
    }

    /// Takes a belief another computer learned. The user's own rulings here
    /// stay, and a newer line wins over an older one.
    pub(crate) fn adopt(&mut self, key: Subject, mut other: Belief) {
        let sane = match other.shape {
            Shape::Rate { yes, no } => yes.is_finite() && no.is_finite() && yes >= 0.0 && no >= 0.0,
            Shape::Level { mean, n } => mean.is_finite() && n.is_finite() && n >= 0.0,
        };
        if !sane
            || (other.standing == Standing::Pinned && matches!(other.shape, Shape::Level { .. }))
        {
            return;
        }
        if other.standing == Standing::Live && self.predates_forget(other.last_ms) {
            return;
        }
        let Some(mine) = self.map.get(&key) else {
            if self.map.len() < BELIEF_CAP {
                self.map.insert(key, other);
            }
            return;
        };
        let gone = match mine.standing {
            Standing::Forgotten { at_ms } => at_ms.max(mine.forgotten_ms),
            _ => mine.forgotten_ms,
        };
        let takes = match (mine.standing, other.standing) {
            (Standing::Wrong, _) => false,
            (_, Standing::Wrong) => true,
            (Standing::Forgotten { .. }, Standing::Forgotten { .. }) => false,
            (Standing::Forgotten { .. }, _) => other.last_ms > gone,
            (Standing::Pinned, Standing::Live) => false,
            (Standing::Live, Standing::Pinned) => true,
            (_, Standing::Forgotten { at_ms }) => at_ms >= mine.last_ms,
            _ => other.last_ms > mine.last_ms,
        };
        if takes {
            other.forgotten_ms = other.forgotten_ms.max(gone);
            other.seen = mine.seen.clone();
            self.map.insert(key, other);
        }
    }

    /// Learns from one signal under the signal's own subject. Says whether
    /// a belief changed.
    pub fn apply(&mut self, s: &Signal) -> bool {
        self.learn(s, "signals")
    }

    /// A signal about a node revision this belief already counted changes
    /// nothing, so a replay, a second app or a restart never counts it twice.
    fn learn(&mut self, s: &Signal, source: &str) -> bool {
        if let Some(rev) = s.rev
            && self
                .map
                .get(&s.subject)
                .is_some_and(|b| b.seen.contains(&rev))
        {
            return false;
        }
        let changed = match (s.kind, s.kind.vote()) {
            (Kind::Measured, _) => self.measure(&s.subject, s.value, s.at_ms, source),
            (_, Some(yes)) if s.subject.area() == "trait" => {
                self.vote_weighted(&s.subject, yes, s.value, s.at_ms, source)
            }
            (_, Some(yes)) => self.vote(&s.subject, yes, s.at_ms, source),
            (_, None) => false,
        };
        if changed
            && let Some(rev) = s.rev
            && let Some(b) = self.map.get_mut(&s.subject)
        {
            if b.seen.len() >= SEEN_MAX {
                b.seen.remove(0);
            }
            b.seen.push(rev);
        }
        changed
    }

    /// What a fact from `at_ms` still weighs. One older than the belief's
    /// last update has faded since, exactly as if it had been counted on
    /// time. `None` when next to nothing is left.
    fn weight_now(&self, key: &Subject, weight: f32, at_ms: u64) -> Option<f32> {
        let faded = match self.map.get(key) {
            Some(b) if b.standing == Standing::Live => fade(at_ms, b.last_ms),
            _ => 1.0,
        };
        let weight = weight * faded;
        (weight >= MIN_WEIGHT).then_some(weight)
    }

    /// Counts one thing that went for (`yes`) or against the subject.
    pub fn vote(&mut self, key: &Subject, yes: bool, at_ms: u64, source: &str) -> bool {
        self.vote_weighted(key, yes, 1.0, at_ms, source)
    }

    fn vote_weighted(
        &mut self,
        key: &Subject,
        yes: bool,
        weight: f32,
        at_ms: u64,
        source: &str,
    ) -> bool {
        if !(weight > 0.0 && weight <= 1.0) {
            return false;
        }
        let Some(weight) = self.weight_now(key, weight, at_ms) else {
            return false;
        };
        let fresh = Shape::Rate { yes: 0.0, no: 0.0 };
        let Some(b) = self.slot(key, fresh, at_ms, source) else {
            return false;
        };
        b.advance(at_ms);
        // The side it leaned to before this vote, once there is enough
        // behind it for a run the other way to mean something.
        let lean = match b.shape {
            Shape::Rate { yes: y, no: n } if y + n >= BREAK_MIN_EVIDENCE && y != n => Some(y > n),
            _ => None,
        };
        // A passive glance or a late signal may gently change the score, but
        // cannot start, end or finish the run that makes an abrupt reversal:
        // that is for full-strength votes.
        if weight == 1.0 {
            b.against = match lean {
                Some(side) if side != yes => b.against.saturating_add(1),
                _ => 0,
            };
        }
        let broke = weight == 1.0 && b.against >= BREAK_RUN;
        match &mut b.shape {
            Shape::Rate { yes: y, no: n } => {
                if broke {
                    // The old habit ended: most of its count goes at once.
                    *(if yes { &mut *n } else { &mut *y }) *= BREAK_KEEP;
                }
                *(if yes { y } else { n }) += weight;
            }
            // A subject holds one shape: a vote can't turn a level into a rate.
            Shape::Level { .. } => return false,
        }
        if broke {
            b.against = 0;
        }
        true
    }

    /// Folds one measured number into the subject's running average.
    pub fn measure(&mut self, key: &Subject, x: f32, at_ms: u64, source: &str) -> bool {
        if !x.is_finite() {
            return false;
        }
        let Some(weight) = self.weight_now(key, 1.0, at_ms) else {
            return false;
        };
        let fresh = Shape::Level { mean: 0.0, n: 0.0 };
        let Some(b) = self.slot(key, fresh, at_ms, source) else {
            return false;
        };
        b.advance(at_ms);
        match &mut b.shape {
            Shape::Level { mean, n } => {
                *n += weight;
                *mean += (x - *mean) * weight / *n;
                true
            }
            Shape::Rate { .. } => false,
        }
    }

    /// The user's Forget. Says whether there was anything to forget.
    pub fn forget(&mut self, key: &Subject, now_ms: u64) -> bool {
        match self.map.get_mut(key) {
            Some(b) if b.standing != Standing::Wrong => {
                b.standing = Standing::Forgotten { at_ms: now_ms };
                b.forgotten_ms = b.forgotten_ms.max(now_ms);
                b.shape = match b.shape {
                    Shape::Rate { .. } => Shape::Rate { yes: 0.0, no: 0.0 },
                    Shape::Level { .. } => Shape::Level { mean: 0.0, n: 0.0 },
                };
                true
            }
            _ => false,
        }
    }

    /// The user's "That's wrong". Works on a subject nothing was learned
    /// about yet, so it can be ruled out ahead of time.
    pub fn mark_wrong(&mut self, key: &Subject, now_ms: u64) {
        let fresh = Shape::Rate { yes: 0.0, no: 0.0 };
        let b = self
            .map
            .entry(key.clone())
            .or_insert_with(|| Belief::new(fresh, now_ms, "user"));
        b.standing = Standing::Wrong;
        b.shape = match b.shape {
            Shape::Rate { .. } => Shape::Rate { yes: 0.0, no: 0.0 },
            Shape::Level { .. } => Shape::Level { mean: 0.0, n: 0.0 },
        };
    }

    /// The user's "always": the subject holds from now on, whatever was or
    /// will be counted. Forget and "That's wrong" still overrule it. A
    /// measured number can't be pinned; says whether it was.
    pub fn pin(&mut self, key: &Subject, now_ms: u64) -> bool {
        let fresh = Shape::Rate { yes: 0.0, no: 0.0 };
        let b = self
            .map
            .entry(key.clone())
            .or_insert_with(|| Belief::new(fresh, now_ms, "user"));
        if matches!(b.shape, Shape::Level { .. }) {
            return false;
        }
        b.standing = Standing::Pinned;
        b.last_ms = now_ms;
        true
    }

    /// The belief a new fact at `at_ms` may change: `None` when the user
    /// ruled it out or pinned it, forgot it after that time, or the store is
    /// full of lines the user locked.
    fn slot(
        &mut self,
        key: &Subject,
        fresh: Shape,
        at_ms: u64,
        source: &str,
    ) -> Option<&mut Belief> {
        if self.predates_forget(at_ms) {
            return None;
        }
        match self.map.get_mut(key) {
            Some(b) => match b.standing {
                Standing::Wrong | Standing::Pinned => return None,
                Standing::Forgotten { at_ms: gone } => {
                    let gone = gone.max(b.forgotten_ms);
                    if at_ms <= gone {
                        return None;
                    }
                    let seen = std::mem::take(&mut b.seen);
                    *b = Belief {
                        forgotten_ms: gone,
                        seen,
                        ..Belief::new(fresh, at_ms, source)
                    };
                }
                Standing::Live if b.forgotten_ms > 0 && at_ms <= b.forgotten_ms => return None,
                Standing::Live => {}
            },
            None => {
                if self.map.len() >= BELIEF_CAP && !self.drop_weakest(at_ms) {
                    return None;
                }
                self.map
                    .insert(key.clone(), Belief::new(fresh, at_ms, source));
            }
        }
        self.map.get_mut(key)
    }

    /// Learns from one synthesized contextual AMR node (`learned` and
    /// `continue_learning`), ignoring raw chat noise, stale cards, and
    /// profile-excluded sources.
    pub fn apply_context_node(&mut self, node: &crate::amr::Node, at_ms: u64) -> bool {
        let signals = super::habit::context_habit_signals(std::slice::from_ref(node), at_ms);
        let mut changed = false;
        for s in signals {
            changed |= self.learn(&s, "context");
        }
        changed
    }

    /// Learns from a slice of AMR nodes, returning how many nodes changed beliefs.
    pub fn apply_context_nodes(&mut self, nodes: &[crate::amr::Node], at_ms: u64) -> usize {
        nodes
            .iter()
            .filter(|node| self.apply_context_node(node, at_ms))
            .count()
    }

    /// True when the user has not marked this contextual habit or its active
    /// loop as `Standing::Wrong`.
    pub fn allows_context_habit(&self, habit: &super::habit::ContextHabit) -> bool {
        let is_wrong = |sub: Option<Subject>| {
            sub.and_then(|s| self.get(&s))
                .is_some_and(|b| b.standing == Standing::Wrong)
        };
        !is_wrong(habit.subject()) && !is_wrong(habit.loop_subject())
    }

    /// Active contextual learning loop beliefs (`loop:*`) with non-zero faded
    /// evidence at `now_ms`.
    pub fn active_context_loop_count(&self, now_ms: u64) -> usize {
        self.map
            .iter()
            .filter(|(s, b)| s.area() == "loop" && b.live() && b.evidence(now_ms) > 0.0)
            .count()
    }

    /// Drops the belief with the least evidence, the oldest on a tie. A line
    /// the user marked wrong is never dropped.
    fn drop_weakest(&mut self, now_ms: u64) -> bool {
        let weakest = self
            .map
            .iter()
            .filter(|(_, b)| !matches!(b.standing, Standing::Wrong | Standing::Pinned))
            .min_by(|(_, a), (_, b)| {
                a.evidence(now_ms)
                    .total_cmp(&b.evidence(now_ms))
                    .then(a.last_ms.cmp(&b.last_ms))
            })
            .map(|(k, _)| k.clone());
        match weakest {
            Some(k) => self.map.remove(&k).is_some(),
            None => false,
        }
    }
}
