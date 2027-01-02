//! The chip ranker: which few chips a row shows, learned from what the person
//! picks and hides, with no model call and no setting.
//!
//! `build_quick_chips` gathers the candidate pool. This module turns it into
//! a row:
//!
//! 1. **Fatigue**: a chip shown five times in three days and never picked
//!    rests for three days.
//! 2. **Score**: a linear model over a dozen cached features, learned online
//!    (what the person did with each chip before comes from the learning
//!    engine's belief about that chip, so the row and the "What I've
//!    learned" page read the same numbers)
//!    as a diagonal Bayesian logistic regression (Chapelle and Li, "An
//!    Empirical Evaluation of Thompson Sampling", 2011). Each row draws its
//!    weights from the posterior (Thompson sampling), so a chip that might be
//!    better gets tried now and then. The spread grows with evidence as
//!    n/(n+50): with no history the draw is the prior mean, which ranks
//!    exactly by the engine's own score, as before.
//!    A chip the person marked wrong is never shown.
//! 3. **Diversify**: maximal marginal relevance (λ 0.7), one chip per intent.
//! 4. **Gate**: once the person has seen enough rows, a row whose best chip
//!    is unlikely to be picked is not shown at all.
//! 5. **Propensity**: how often each chip would land in its slot over many
//!    draws, logged with the row so offline evaluation can correct for it.
//!    A due habit chip (`learn::habit`) is not in the draw: the decision engine
//!    already weighed it, so it takes one of the row's last slots, never the
//!    first one or a pinned chip's. Steps 3 to 5 see the row it leaves.
//! 6. **Holdout**: one boundary in twenty shows no row, logged, so
//!    `chip_health` can tell whether chips make the next step faster.
//!
//! The draw is seeded per boundary (a turn ending, a page opening), never per
//! keystroke, so a row does not reshuffle while the person types.

use serde::{Deserialize, Serialize};

use crate::chip_store::{chip_log_key, ChipClient, ChipOutcome};
use crate::chips::{
    chip_memory_key, quick_chip_intent, user_pinned, ChipKind, ChipMemory, QuickChip,
};
use crate::learn::{habit, Beliefs, Standing, Subject};

/// Chips a row shows at most, on every surface.
pub const CHIP_ROW_MAX: usize = 3;
/// Feature count. A stored model of another size is reset to the prior.
const DIMS: usize = 12;
/// Evidence at which the draw's spread reaches half its full width.
const SPREAD_HALF_AT: f32 = 50.0;
const MMR_LAMBDA: f32 = 0.7;
const FATIGUE_SHOWS: usize = 5;
const FATIGUE_WINDOW_MS: u64 = 3 * 24 * 60 * 60 * 1000;
/// Rows the person must have seen before the gate can hide one.
const GATE_MIN_SHOWS: u32 = 50;
/// Draws used to estimate each chip's propensity.
const PROPENSITY_DRAWS: u64 = 32;
/// Weight of a whole ignored visible row (one weak negative per row).
pub const IGNORED_ROW_WEIGHT: f32 = 0.1;
/// Share of shown rows whose slot order is shuffled for examination estimates.
pub const SHUFFLE_PERCENT: u64 = 8;
/// Shuffled rows needed before IPS weights leave 1.0 (warm-up).
pub const SHUFFLE_WARMUP: u32 = 20;
/// Laplace add-one for θ_k = (picks + a) / (shows + a + b).
const EXAM_A: f32 = 1.0;
const EXAM_B: f32 = 1.0;
/// Clipped inverse-propensity bounds for pick updates.
pub const IPS_W_MIN: f32 = 0.25;
pub const IPS_W_MAX: f32 = 4.0;

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Running examination counts from shuffled rows only (outside `CHIP_LOG_MAX`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotExam {
    /// Shuffled rows that exposed each slot.
    #[serde(default)]
    pub shows: [u32; CHIP_ROW_MAX],
    /// Picks in each slot on shuffled rows.
    #[serde(default)]
    pub picks: [u32; CHIP_ROW_MAX],
    /// Total shuffled rows recorded.
    #[serde(default)]
    pub rows: u32,
}

impl SlotExam {
    pub fn is_empty(&self) -> bool {
        self.rows == 0
            && self.shows.iter().all(|&n| n == 0)
            && self.picks.iter().all(|&n| n == 0)
    }

    /// A shuffled row of `n` chips was shown: each occupied slot counts once.
    pub fn note_shown(&mut self, n: usize) {
        self.rows = self.rows.saturating_add(1);
        for show in self.shows.iter_mut().take(n.min(CHIP_ROW_MAX)) {
            *show = show.saturating_add(1);
        }
    }

    /// A pick landed in `slot` on a shuffled row.
    pub fn note_pick(&mut self, slot: u8) {
        let i = slot as usize;
        if i < CHIP_ROW_MAX {
            self.picks[i] = self.picks[i].saturating_add(1);
        }
    }

    /// θ_k with Laplace smoothing.
    pub fn theta(&self, slot: usize) -> f32 {
        if slot >= CHIP_ROW_MAX {
            return 0.5;
        }
        let shows = self.shows[slot] as f32;
        let picks = self.picks[slot] as f32;
        (picks + EXAM_A) / (shows + EXAM_A + EXAM_B)
    }

    /// Clipped IPS weight for a pick in `slot`; 1.0 while warming up.
    pub fn ips_weight(&self, slot: u8) -> f32 {
        if self.rows < SHUFFLE_WARMUP {
            return 1.0;
        }
        let k = slot as usize;
        if k >= CHIP_ROW_MAX {
            return 1.0;
        }
        let theta_k = self.theta(k);
        if theta_k <= 0.0 || !theta_k.is_finite() {
            return 1.0;
        }
        let w = self.theta(0) / theta_k;
        if !w.is_finite() {
            return 1.0;
        }
        w.clamp(IPS_W_MIN, IPS_W_MAX)
    }
}

/// What each feature means, in [`features`] order.
const FEATURE_NAMES: [&str; DIMS] = [
    "bias",
    "engine score",
    "picked before",
    "next-step odds",
    "turned down",
    "ask",
    "page",
    "command",
    "time of day",
    "predicted",
    "learned habit",
    "from the reply",
];

/// The learned model, kept in chip memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChipRanker {
    /// Posterior means.
    pub mean: Vec<f32>,
    /// Posterior precisions (1 / variance).
    pub precision: Vec<f32>,
    /// Labelled chips learned from.
    pub learned: u32,
    /// Rows shown and rows with a pick, for the gate.
    pub rows: u32,
    pub picks: u32,
    /// Label policy version the stored weights were trained under.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub label_policy: u8,
    /// The last ranked rows, per surface: what the log writes when the row is
    /// shown. Rebuilt every boundary, never saved.
    #[serde(skip)]
    pub last: Vec<RankedChip>,
    /// Whether the last ranked row's display order was shuffled. Never saved.
    #[serde(skip)]
    pub last_shuffled: bool,
}

/// A ranked chip's features and propensity, waiting for its row to be shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RankedChip {
    pub surface: String,
    pub client: ChipClient,
    pub key: String,
    pub p: f32,
    pub x: Vec<f32>,
}

impl Default for ChipRanker {
    fn default() -> Self {
        let mut mean = vec![0.0; DIMS];
        let mut precision = vec![1.0; DIMS];
        // Day one: the engine's own score decides (high weight, held firm),
        // everything else starts neutral and is learned.
        mean[0] = -2.0;
        mean[1] = 4.0;
        precision[1] = 25.0;
        Self {
            mean,
            precision,
            learned: 0,
            rows: 0,
            picks: 0,
            label_policy: crate::chip_store::CHIP_LABEL_POLICY_VERSION,
            last: Vec::new(),
            last_shuffled: false,
        }
    }
}

impl ChipRanker {
    fn fit(&mut self) {
        if self.mean.len() != DIMS || self.precision.len() != DIMS {
            let keep = (self.rows, self.picks);
            *self = Self::default();
            (self.rows, self.picks) = keep;
        }
    }

    /// How far a draw may stray from the mean: none with no evidence.
    fn spread(&self) -> f32 {
        let n = self.learned as f32;
        n / (n + SPREAD_HALF_AT)
    }

    /// One online Laplace step for a labelled chip.
    fn learn(&mut self, x: &[f32], picked: bool, weight: f32) {
        self.fit();
        if x.len() != DIMS {
            return;
        }
        let p = sigmoid(dot(&self.mean, x));
        let y = if picked { 1.0 } else { 0.0 };
        for ((mean, precision), &xi) in self.mean.iter_mut().zip(self.precision.iter_mut()).zip(x) {
            *precision += weight * xi * xi * p * (1.0 - p);
            *mean += weight * (y - p) * xi / *precision;
        }
        self.learned = self.learned.saturating_add(1);
    }

    /// The model's weights in plain words, strongest first (for diagnostics).
    pub fn weights(&self) -> Vec<(&'static str, f32)> {
        let mut out: Vec<_> = FEATURE_NAMES
            .iter()
            .copied()
            .zip(self.mean.iter().copied())
            .collect();
        out.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        out
    }
}

/// When and where a row is ranked.
#[derive(Debug, Clone, Copy)]
pub struct RankCtx<'a> {
    pub surface: &'a str,
    /// Who asked: each client's notes and log rows are its own.
    pub client: ChipClient,
    pub hour: u8,
    pub now_ms: u64,
    /// Same boundary, same seed: the row holds still while the person types.
    pub seed: u64,
    pub max: usize,
}

/// What the learning engine holds about one chip, read once per row.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Heard {
    /// 0 to 1: how surely the person picks it.
    picked: f32,
    /// 0 to 1: how surely the person passes it over or hides it.
    turned_down: f32,
    /// The person marked it wrong: it is never shown.
    wrong: bool,
    /// The person's own rule: a habit chip never takes its slot.
    pinned: bool,
}

fn heard(beliefs: &Beliefs, chip: &QuickChip, now_ms: u64) -> Heard {
    let Some(belief) = Subject::new("chip", &chip_log_key(chip)).and_then(|s| beliefs.get(&s))
    else {
        return Heard::default();
    };
    let pinned = belief.standing == Standing::Pinned;
    let Some(rate) = belief.rate() else {
        return Heard {
            wrong: belief.standing == Standing::Wrong,
            pinned,
            ..Heard::default()
        };
    };
    let sure = belief.confidence(now_ms);
    Heard {
        picked: rate * sure,
        turned_down: (1.0 - rate) * sure,
        wrong: false,
        pinned,
    }
}

/// Rank `pool` into a row of at most `ctx.max` (and [`CHIP_ROW_MAX`]) chips.
/// Notes each chip's features and propensity for the log. What the person
/// did with each chip before is read from the learning engine.
pub fn rank_quick_chips(
    mem: &mut ChipMemory,
    pool: Vec<QuickChip>,
    ctx: RankCtx<'_>,
) -> Vec<QuickChip> {
    // Read and let go of the engine before ranking, which may log to it.
    let known = heard_all(&pool, ctx.now_ms);
    rank(mem, pool, known, ctx)
}

fn heard_all(pool: &[QuickChip], now_ms: u64) -> Vec<Heard> {
    crate::learn::hub::read(|e| pool.iter().map(|c| heard(e.beliefs(), c, now_ms)).collect())
        .unwrap_or_else(|| vec![Heard::default(); pool.len()])
}

/// Whether `pool`, which has no habit chips yet, gets a row on this boundary:
/// the gate is open and it is not held back. Asked before the habits are, so
/// a row nobody sees never spends the day's try. Logs nothing.
pub fn row_shows(mem: &ChipMemory, pool: &[QuickChip], ctx: RankCtx<'_>) -> bool {
    let mut ranker = mem.ranker.clone();
    ranker.fit();
    let field = Field::new(mem, pool.to_vec(), heard_all(pool, ctx.now_ms), ctx);
    let row = field.draw(&ranker, ctx.seed);
    !gate_closed(&ranker, &field.xs, &row) && !held_back(&field.pool, ctx.seed)
}

/// The chips of `pool` the person made a rule of ("Always").
pub fn pinned_chips(pool: &[QuickChip], now_ms: u64) -> Vec<&QuickChip> {
    pool.iter()
        .zip(heard_all(pool, now_ms))
        .filter_map(|(c, h)| h.pinned.then_some(c))
        .collect()
}

fn held_back(pool: &[QuickChip], seed: u64) -> bool {
    crate::chip_health::in_holdout(seed) && crate::chip_health::holdout_allowed(pool)
}

/// The chips one boundary ranks: `base` competes in the draw, `habits` have
/// their slots kept. Both index `pool`.
struct Field {
    pool: Vec<QuickChip>,
    known: Vec<Heard>,
    xs: Vec<Vec<f32>>,
    base: Vec<usize>,
    habits: Vec<usize>,
    /// The custom chips the person pinned: always shown, and first.
    pins: Vec<usize>,
    max: usize,
}

impl Field {
    fn new(mem: &ChipMemory, pool: Vec<QuickChip>, known: Vec<Heard>, ctx: RankCtx<'_>) -> Self {
        let (pool, known): (Vec<QuickChip>, Vec<Heard>) = pool
            .into_iter()
            .zip(known)
            .filter_map(|(c, mut h)| {
                if h.wrong {
                    return None;
                }
                if user_pinned(mem, &c) {
                    h.pinned = true;
                } else if fatigued(mem, &c, ctx.now_ms) {
                    return None;
                }
                Some((c, h))
            })
            .unzip();
        let pins = (0..pool.len())
            .filter(|&i| user_pinned(mem, &pool[i]))
            .collect();
        let (mut habits, base): (Vec<usize>, Vec<usize>) =
            (0..pool.len()).partition(|&i| pool[i].id.starts_with(habit::CHIP_PREFIX));
        habits.truncate(habit::CHIPS_MAX);
        let top = base.iter().map(|&i| pool[i].score).fold(f32::MIN, f32::max);
        let candidate_keys: Vec<String> = pool.iter().map(chip_memory_key).collect();
        let xs = pool
            .iter()
            .zip(&known)
            .map(|(c, h)| features(mem, c, *h, top, &candidate_keys, ctx))
            .collect();
        Self {
            pool,
            known,
            xs,
            base,
            habits,
            pins,
            max: ctx.max.clamp(1, CHIP_ROW_MAX),
        }
    }

    /// The drawn row, before the habits take their slots.
    fn draw(&self, ranker: &ChipRanker, seed: u64) -> Vec<usize> {
        select(ranker, &self.pool, &self.xs, &self.base, seed, self.max)
    }

    /// `row` with the habits at its end. They take the places of its last
    /// chips, but never the first chip's or a pinned one's.
    fn with_habits(&self, mut row: Vec<usize>) -> Vec<usize> {
        for &habit in &self.habits {
            if row.len() >= self.max {
                let Some(slot) = (1..row.len())
                    .rev()
                    .find(|&s| !self.known[row[s]].pinned && !self.habits.contains(&row[s]))
                else {
                    break;
                };
                row.remove(slot);
            }
            row.push(habit);
        }
        row
    }

    /// Put the person's pinned custom chips at the front of the row.
    fn with_user_pins(&self, mut row: Vec<usize>) -> Vec<usize> {
        for &i in self.pins.iter().rev() {
            if let Some(pos) = row.iter().position(|&j| j == i) {
                row.remove(pos);
            }
            if row.len() >= self.max {
                let Some(slot) = (0..row.len())
                    .rev()
                    .find(|&s| !self.known[row[s]].pinned)
                else {
                    break;
                };
                row.remove(slot);
            }
            row.insert(0, i);
        }
        row.truncate(self.max);
        row
    }
}

/// [`rank_quick_chips`] over `beliefs` in place of the running engine's.
#[cfg(test)]
pub(crate) fn rank_quick_chips_from(
    beliefs: &Beliefs,
    mem: &mut ChipMemory,
    pool: Vec<QuickChip>,
    ctx: RankCtx<'_>,
) -> Vec<QuickChip> {
    let known = pool.iter().map(|c| heard(beliefs, c, ctx.now_ms)).collect();
    rank(mem, pool, known, ctx)
}

fn rank(
    mem: &mut ChipMemory,
    pool: Vec<QuickChip>,
    known: Vec<Heard>,
    ctx: RankCtx<'_>,
) -> Vec<QuickChip> {
    mem.ranker.fit();
    mem.ranker
        .last
        .retain(|r| !(r.surface == ctx.surface && r.client == ctx.client));
    mem.ranker.last_shuffled = false;
    let field = Field::new(mem, pool, known, ctx);
    if field.pool.is_empty() {
        return Vec::new();
    }
    let drawn = field.draw(&mem.ranker, ctx.seed);
    let gated = gate_closed(&mem.ranker, &field.xs, &drawn);
    // A gated or held-back row still shows the chips the person pinned. It
    // is not logged as held back: it isn't empty.
    let quiet = gated || held_back(&field.pool, ctx.seed);
    if quiet && field.pins.is_empty() {
        if !gated {
            crate::chip_health::log_holdout(mem, ctx.surface, ctx.client, ctx.now_ms);
        }
        return Vec::new();
    }
    let arrange = |drawn: Vec<usize>| {
        if quiet {
            field.pins.iter().copied().take(field.max).collect()
        } else {
            field.with_user_pins(field.with_habits(drawn))
        }
    };
    let mut row = arrange(drawn);
    let Field { pool, xs, .. } = &field;
    // Propensity: share of draws that put the same chip in the same policy slot
    // (pre-shuffle). Thompson p is not an IPS weight for position bias.
    let mut hits = vec![0u32; row.len()];
    if mem.ranker.spread() > 0.0 {
        for d in 1..=PROPENSITY_DRAWS {
            let seed = ctx.seed ^ d.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let other = arrange(field.draw(&mem.ranker, seed));
            for (slot, &i) in row.iter().enumerate() {
                if other.get(slot) == Some(&i) {
                    hits[slot] += 1;
                }
            }
        }
    }
    // Carry each chip's policy propensity with it through a display shuffle.
    let mut props: Vec<f32> = row
        .iter()
        .enumerate()
        .map(|(slot, _)| {
            if mem.ranker.spread() > 0.0 {
                (hits[slot] + 1) as f32 / (PROPENSITY_DRAWS + 1) as f32
            } else {
                1.0
            }
        })
        .collect();
    let shuffled = field.pins.is_empty() && should_shuffle(ctx.seed, row.len());
    if shuffled {
        shuffle_row(&mut row, &mut props, ctx.seed);
        mem.ranker.last_shuffled = true;
    }
    let mut out = Vec::with_capacity(row.len());
    for (slot, &i) in row.iter().enumerate() {
        mem.ranker.last.push(RankedChip {
            surface: ctx.surface.to_string(),
            client: ctx.client,
            key: chip_log_key(&pool[i]),
            p: props[slot],
            x: xs[i].iter().map(|v| (v * 100.0).round() / 100.0).collect(),
        });
        let mut c = pool[i].clone();
        c.primary = slot == 0;
        out.push(c);
    }
    out
}

/// Whether this boundary shuffles the already-selected row for examination.
fn should_shuffle(seed: u64, n: usize) -> bool {
    n > 1 && (SplitMix(seed ^ 0x5eed_5a17).next_u64() % 100) < SHUFFLE_PERCENT
}

/// Fisher–Yates on `row` (and matching `props`) with the boundary seed.
fn shuffle_row(row: &mut [usize], props: &mut [f32], seed: u64) {
    let mut rng = SplitMix(seed ^ 0x5eed_5a17);
    for i in (1..row.len()).rev() {
        let j = (rng.next_u64() as usize) % (i + 1);
        row.swap(i, j);
        props.swap(i, j);
    }
}

/// One draw over `among`: sampled scores, then MMR with one chip per intent.
fn select(
    ranker: &ChipRanker,
    pool: &[QuickChip],
    xs: &[Vec<f32>],
    among: &[usize],
    seed: u64,
    max: usize,
) -> Vec<usize> {
    let mut rng = SplitMix(seed);
    let spread = ranker.spread();
    let w: Vec<f32> = (0..DIMS)
        .map(|i| {
            let sd = (spread / ranker.precision[i].max(1e-3)).sqrt();
            ranker.mean[i] + sd * rng.normal()
        })
        .collect();
    let scores: Vec<f32> = xs.iter().map(|x| dot(&w, x)).collect();
    let lo = among.iter().map(|&i| scores[i]).fold(f32::MAX, f32::min);
    let hi = among.iter().map(|&i| scores[i]).fold(f32::MIN, f32::max);
    let norm = |s: f32| if hi > lo { (s - lo) / (hi - lo) } else { 1.0 };
    let intents: Vec<Option<&'static str>> = pool.iter().map(quick_chip_intent).collect();
    let mut picked: Vec<usize> = Vec::new();
    while picked.len() < max {
        let mut best: Option<(usize, f32)> = None;
        for &i in among {
            if picked.contains(&i) {
                continue;
            }
            if intents[i].is_some() && picked.iter().any(|&j| intents[j] == intents[i]) {
                continue;
            }
            let sim = picked
                .iter()
                .map(|&j| label_overlap(&pool[i].label, &pool[j].label))
                .fold(0.0, f32::max);
            let mmr = MMR_LAMBDA * norm(scores[i]) - (1.0 - MMR_LAMBDA) * sim;
            // Strictly greater: equal chips keep the engine's order.
            if best.is_none_or(|(_, b)| mmr > b) {
                best = Some((i, mmr));
            }
        }
        match best {
            Some((i, _)) => picked.push(i),
            None => break,
        }
    }
    picked
}

/// Shared words between two labels (Jaccard), 0 to 1.
fn label_overlap(a: &str, b: &str) -> f32 {
    let words = |s: &str| -> Vec<String> {
        s.split_whitespace()
            .map(|w| {
                w.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase()
            })
            .filter(|w| w.len() > 2)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = a.iter().filter(|w| b.contains(w)).count() as f32;
    let all = (a.len() + b.len()) as f32 - shared;
    shared / all
}

/// The gate: with enough rows behind it, hide a row whose best chip is
/// clearly less likely to be picked than this person's usual pick rate.
fn gate_closed(ranker: &ChipRanker, xs: &[Vec<f32>], row: &[usize]) -> bool {
    if ranker.rows < GATE_MIN_SHOWS || row.is_empty() {
        return false;
    }
    let rate = ranker.picks as f32 / ranker.rows.max(1) as f32;
    let bar = (rate * 0.5).clamp(0.01, 0.15);
    let best = row
        .iter()
        .map(|&i| sigmoid(dot(&ranker.mean, &xs[i])))
        .fold(0.0, f32::max);
    best < bar
}

/// Shown at least five times in three days and never picked.
fn fatigued(mem: &ChipMemory, chip: &QuickChip, now: u64) -> bool {
    let key = chip_log_key(chip);
    let mut shown = 0;
    for e in mem.events.iter().rev() {
        if now.saturating_sub(e.at) > FATIGUE_WINDOW_MS {
            break;
        }
        if matches!(&e.outcome, Some(ChipOutcome::Picked { key: k, .. }) if *k == key) {
            return false;
        }
        if e.shown.iter().any(|s| s.key == key) {
            shown += 1;
        }
    }
    shown >= FATIGUE_SHOWS
}

/// The chip's features, each about 0 to 1, in [`FEATURE_NAMES`] order.
fn features(
    mem: &ChipMemory,
    chip: &QuickChip,
    heard: Heard,
    top: f32,
    candidate_keys: &[String],
    ctx: RankCtx<'_>,
) -> Vec<f32> {
    let key = chip_memory_key(chip);
    let hit = mem.hits.iter().find(|h| h.key == key);
    let engine = if top > 0.0 {
        (chip.score / top).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let next = crate::chips::transition_next_step_odds(mem, &key, candidate_keys, ctx.now_ms);
    let at_hour = hit.map_or(0.0, |h| {
        let peak = h.hour_hits.iter().copied().max().unwrap_or(0);
        let now = h.hour_hits.get(usize::from(ctx.hour)).copied().unwrap_or(0);
        if peak > 0 {
            now as f32 / peak as f32
        } else {
            0.0
        }
    });
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    vec![
        1.0,
        engine,
        heard.picked,
        next,
        heard.turned_down,
        flag(chip.kind == ChipKind::Chat),
        flag(chip.kind == ChipKind::Nav),
        flag(chip.kind == ChipKind::Shell),
        at_hour,
        flag(chip.id.starts_with("pred-")),
        flag(
            ["learn-", "pred-habit", habit::CHIP_PREFIX]
                .iter()
                .any(|p| chip.id.starts_with(p)),
        ),
        flag(chip.id.starts_with(crate::chip_trailer::REPLY_CHIP_PREFIX)),
    ]
}

/// What the ranker noted for `key` on `client`'s `surface` row when it built
/// the row.
pub(crate) fn ranked_note(
    mem: &ChipMemory,
    surface: &str,
    client: ChipClient,
    key: &str,
) -> Option<RankedChip> {
    mem.ranker
        .last
        .iter()
        .find(|r| r.surface == surface && r.client == client && r.key == key)
        .cloned()
}

/// Learn from a closed row: the picked chip is a yes and other shown chips are
/// unobserved; an explicit hide is a full no; an ignored visible row teaches
/// one weak no across the row with no position bias. Pick updates use clipped
/// IPS weights from [`SlotExam`] once enough shuffled rows exist.
pub(crate) fn learn_from_row(
    ranker: &mut ChipRanker,
    exam: &mut SlotExam,
    shown: &[crate::chip_store::ShownChip],
    outcome: Option<&ChipOutcome>,
    shuffled: bool,
) {
    if shown.is_empty() {
        return;
    }
    ranker.rows = ranker.rows.saturating_add(1);
    match outcome {
        Some(ChipOutcome::Picked { slot, .. }) => {
            ranker.picks = ranker.picks.saturating_add(1);
            // Weight from the exam as it stood when the row was shown; then count.
            let weight = exam.ips_weight(*slot);
            if shuffled {
                exam.note_pick(*slot);
            }
            if let Some(s) = shown.iter().find(|s| s.slot == *slot) {
                ranker.learn(&s.x, true, weight);
            }
        }
        Some(ChipOutcome::Dismissed { slot, .. }) => {
            if let Some(s) = shown.iter().find(|s| s.slot == *slot) {
                ranker.learn(&s.x, false, 1.0);
            }
        }
        None => {
            ranker.learn_ignored_row(shown, IGNORED_ROW_WEIGHT);
        }
    }
}

impl ChipRanker {
    /// Apply one weak negative update across all visible chips in an ignored
    /// row simultaneously from the pre-update weights so chip order never
    /// biases the gradient.
    fn learn_ignored_row(&mut self, shown: &[crate::chip_store::ShownChip], weight: f32) {
        self.fit();
        let valid: Vec<&[f32]> = shown
            .iter()
            .filter(|s| s.x.len() == DIMS)
            .map(|s| s.x.as_slice())
            .collect();
        if valid.is_empty() {
            return;
        }
        let w_each = weight / valid.len() as f32;
        let mut grad = [0.0f32; DIMS];
        let mut hess = [0.0f32; DIMS];
        for x in valid {
            let p = sigmoid(dot(&self.mean, x));
            let pq = p * (1.0 - p);
            for (i, &xi) in x.iter().enumerate() {
                hess[i] += w_each * xi * xi * pq;
                grad[i] += w_each * (0.0 - p) * xi;
            }
        }
        for i in 0..DIMS {
            self.precision[i] += hess[i];
            self.mean[i] += grad[i] / self.precision[i];
        }
        self.learned = self.learned.saturating_add(1);
    }
}

/// Rebuild derived ranker weights from retained logs under the current label
/// policy without mutating historical `mem.events`. Only retained non-holdout
/// rows with `DIMS`-length features and an explicit outcome or `ignored` mark
/// are replayed; otherwise the ranker resets toward its prior while preserving
/// explicit dismissals and snoozes in `mem.hits`/`mem.snoozed`.
pub(crate) fn migrate_ranker_label_policy(mem: &mut ChipMemory) {
    let last = std::mem::take(&mut mem.ranker.last);
    mem.ranker = ChipRanker::default();
    for e in &mem.events {
        if e.holdout || e.shown.is_empty() || !e.shown.iter().any(|s| s.x.len() == DIMS) {
            continue;
        }
        // Replay with a fresh exam so migration never double-counts slot_exam
        // picks; warm-up keeps weights at 1.0 for the rebuild.
        let mut replay_exam = SlotExam::default();
        if let Some(outcome) = &e.outcome {
            learn_from_row(
                &mut mem.ranker,
                &mut replay_exam,
                &e.shown,
                Some(outcome),
                false,
            );
        } else if e.ignored {
            learn_from_row(
                &mut mem.ranker,
                &mut replay_exam,
                &e.shown,
                None,
                false,
            );
        }
    }
    mem.ranker.last = last;
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z).exp())
}

/// A small seeded generator (SplitMix64): the same boundary draws the same row.
struct SplitMix(u64);

impl SplitMix {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    /// Standard normal (Box-Muller).
    fn normal(&mut self) -> f32 {
        let (u, v) = (self.unit(), self.unit());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip_store::{log_chip_outcome, log_chips_shown};

    fn chip(id: &str, label: &str, score: f32) -> QuickChip {
        QuickChip {
            id: id.into(),
            label: label.into(),
            value: label.into(),
            kind: ChipKind::Chat,
            score,
            hint: String::new(),
            primary: false,
        }
    }

    fn ctx(seed: u64) -> RankCtx<'static> {
        RankCtx {
            surface: "composer",
            client: ChipClient::App,
            hour: 10,
            now_ms: 1_000_000,
            seed,
            max: CHIP_ROW_MAX,
        }
    }

    fn ids(chips: &[QuickChip]) -> Vec<&str> {
        chips.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn with_no_history_the_engine_score_decides() {
        let mut mem = ChipMemory::default();
        let pool = vec![
            chip("a", "Brief me", 5.0),
            chip("b", "Plan the week", 9.0),
            chip("c", "Show my photos", 1.0),
            chip("d", "Tidy downloads", 7.0),
        ];
        for seed in [1, 2, 99] {
            let row = rank_quick_chips(&mut mem, pool.clone(), ctx(seed));
            assert_eq!(ids(&row), ["b", "d", "a"], "seed {seed}");
            assert!(row[0].primary && !row[1].primary && !row[2].primary);
        }
        assert!(mem.ranker.last.iter().all(|r| r.p == 1.0));
    }

    #[test]
    fn equal_scores_keep_the_engine_order() {
        let mut mem = ChipMemory::default();
        let pool = vec![
            chip("a", "Brief me", 1.0),
            chip("b", "Plan the week", 1.0),
            chip("c", "Show my photos", 1.0),
        ];
        let row = rank_quick_chips(&mut mem, pool, ctx(7));
        assert_eq!(ids(&row), ["a", "b", "c"]);
    }

    #[test]
    fn one_chip_per_intent() {
        let mut mem = ChipMemory::default();
        let pool = vec![
            chip("a", "Fix the build", 9.0),
            chip("b", "Fix the test", 8.0),
            chip("c", "Explain this", 7.0),
        ];
        let row = rank_quick_chips(&mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["a", "c"]);
        // A game's name is no intent: its note chip and a real fix share
        // the row.
        let pool = vec![
            chip("game:note:1", "Note for Crash Bandicoot", 9.0),
            chip("b", "Why is it failing", 8.0),
        ];
        let row = rank_quick_chips(&mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["game:note:1", "b"]);
    }

    #[test]
    fn a_chip_passed_over_five_times_rests() {
        let mut mem = ChipMemory::default();
        let stale = chip("a", "Brief me", 9.0);
        let other = chip("b", "Plan the week", 5.0);
        for i in 0..5 {
            log_chips_shown(
                &mut mem,
                "composer",
                ChipClient::App,
                std::slice::from_ref(&stale),
                999_000 + i,
            );
            log_chips_shown(
                &mut mem,
                "home",
                ChipClient::App,
                std::slice::from_ref(&stale),
                999_000 + i,
            );
        }
        let row = rank_quick_chips(&mut mem, vec![stale.clone(), other], ctx(1));
        assert_eq!(ids(&row), ["b"]);
        // Picked once in the window: it is wanted, it stays.
        log_chip_outcome(&mut mem, "home", ChipClient::App, &stale, true, 999_900);
        let row = rank_quick_chips(&mut mem, vec![stale, chip("b", "Plan", 5.0)], ctx(1));
        assert_eq!(ids(&row)[0], "a");
    }

    #[test]
    fn picks_teach_the_ranker() {
        let mut mem = ChipMemory::default();
        // A habit chip the engine scores a little lower keeps getting picked.
        let habit = chip("learn-brief", "Brief me", 8.0);
        let engine = chip("pred-plan", "Plan the week", 9.0);
        let mut t = 1_000_000;
        let mut shown = 0;
        // Forty rows that showed; a held-back boundary teaches nothing.
        while shown < 40 {
            t += 1;
            let row = rank_quick_chips(
                &mut mem,
                vec![engine.clone(), habit.clone()],
                RankCtx {
                    now_ms: t,
                    seed: t,
                    ..ctx(t)
                },
            );
            if row.is_empty() {
                assert!(crate::chip_health::in_holdout(t));
                continue;
            }
            shown += 1;
            log_chips_shown(&mut mem, "composer", ChipClient::App, &row, t);
            log_chip_outcome(&mut mem, "composer", ChipClient::App, &habit, true, t);
        }
        assert!(mem.ranker.learned >= 40);
        let row = rank_quick_chips(&mut mem, vec![engine, habit], ctx(12345));
        assert_eq!(row[0].id, "learn-brief", "{:?}", mem.ranker.weights());
    }

    fn four_and(habits: &[&str]) -> Vec<QuickChip> {
        let mut pool = vec![
            chip("a", "Brief me", 9.0),
            chip("b", "Plan the week", 8.0),
            chip("c", "Show my photos", 7.0),
            chip("d", "Tidy downloads", 6.0),
        ];
        // Scored under all of them: their slots are kept, not won.
        pool.extend(habits.iter().map(|h| chip(h, h, 1.0)));
        pool
    }

    #[test]
    fn due_habits_take_the_last_slots_and_never_the_first() {
        let mut mem = ChipMemory::default();
        let row = rank_quick_chips(&mut mem, four_and(&["habit-1"]), ctx(1));
        assert_eq!(ids(&row), ["a", "b", "habit-1"]);
        assert!(row[0].primary && !row[2].primary);
        let row = rank_quick_chips(&mut mem, four_and(&["habit-1", "habit-2"]), ctx(1));
        assert_eq!(ids(&row), ["a", "habit-1", "habit-2"]);
        // Two at most, and each one's odds go in the log.
        let pool = four_and(&["habit-1", "habit-2", "habit-3"]);
        let row = rank_quick_chips(&mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["a", "habit-1", "habit-2"]);
        log_chips_shown(&mut mem, "composer", ChipClient::App, &row, 1);
        let shown = &mem.events[0].shown;
        assert_eq!(
            shown.iter().map(|s| (s.slot, s.p)).collect::<Vec<_>>(),
            [(0, 1.0), (1, 1.0), (2, 1.0)]
        );
        // Room to spare: nothing gives way.
        let pool = vec![chip("a", "Brief me", 9.0), chip("habit-1", "Tidy up", 1.0)];
        let row = rank_quick_chips(&mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["a", "habit-1"]);
    }

    #[test]
    fn a_habit_shifts_no_odds_but_the_chips_it_moves() {
        let mut mem = ChipMemory::default();
        mem.ranker.learned = 500;
        // Equal scores and different kinds: the drawn weights decide the order.
        let kinds = [ChipKind::Chat, ChipKind::Nav, ChipKind::Shell];
        let mixed = |habits: &[&str]| -> Vec<QuickChip> {
            four_and(habits)
                .into_iter()
                .zip(kinds.into_iter().cycle())
                .map(|(c, kind)| QuickChip {
                    score: 5.0,
                    kind,
                    ..c
                })
                .collect()
        };
        // No history of its own, whatever else ran in this process.
        let none = Beliefs::default();
        let plain = rank_quick_chips_from(&none, &mut mem, mixed(&[]), ctx(3));
        let before = mem.ranker.last.clone();
        assert!(before[0].p < 1.0, "{before:?}");
        let row = rank_quick_chips_from(&none, &mut mem, mixed(&["habit-1"]), ctx(3));
        assert_eq!(ids(&row)[..2], ids(&plain)[..2]);
        let after = &mem.ranker.last;
        assert_eq!((after[0].p, after[1].p), (before[0].p, before[1].p));
        // The habit is there in every draw.
        assert_eq!((row[2].id.as_str(), after[2].p), ("habit-1", 1.0));
    }

    #[test]
    fn a_habit_never_takes_a_pinned_chips_slot() {
        let mut beliefs = Beliefs::default();
        let mut mem = ChipMemory::default();
        let pool = four_and(&["habit-1", "habit-2"]);
        beliefs.vote(&about(&pool[2]), true, 1_000_000, "signals");
        assert!(beliefs.pin(&about(&pool[2]), 1_000_000));
        // Pinned "c" leads or follows; either way it stays, beside the lead.
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["a", "c", "habit-1"]);
    }

    #[test]
    fn a_held_back_or_gated_row_shows_no_habit_either() {
        let mut mem = ChipMemory::default();
        let seed = (0..).find(|s| crate::chip_health::in_holdout(*s)).unwrap();
        assert!(!row_shows(&mem, &four_and(&[]), ctx(seed)));
        assert_eq!(
            rank_quick_chips(&mut mem, four_and(&["habit-1"]), ctx(seed)),
            Vec::new()
        );
        assert!(mem.events[0].holdout);

        let mut mem = ChipMemory::default();
        assert!(row_shows(&mem, &four_and(&[]), ctx(1)));
        // Fifty rows seen and a model sure that nothing here gets picked.
        (mem.ranker.rows, mem.ranker.picks) = (50, 25);
        mem.ranker.mean[0] = -20.0;
        assert!(!row_shows(&mem, &four_and(&[]), ctx(1)));
        assert_eq!(
            rank_quick_chips(&mut mem, four_and(&["habit-1"]), ctx(1)),
            Vec::new()
        );
    }

    fn about(c: &QuickChip) -> Subject {
        Subject::new("chip", &chip_log_key(c)).unwrap()
    }

    #[test]
    fn a_chips_history_is_what_the_learning_engine_holds() {
        let (liked, passed, fresh) = (
            chip("a", "Brief me", 5.0),
            chip("b", "Plan the week", 5.0),
            chip("c", "Show my photos", 5.0),
        );
        let mut beliefs = Beliefs::default();
        for _ in 0..20 {
            beliefs.vote(&about(&liked), true, 1_000_000, "signals");
            beliefs.vote(&about(&passed), false, 1_000_000, "signals");
        }
        let mut mem = ChipMemory::default();
        let pool = vec![liked.clone(), passed.clone(), fresh.clone()];
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), ctx(1));
        assert_eq!(ids(&row), ["a", "b", "c"]);
        // Picked before (slot 2) and turned down (slot 4), as logged.
        let x = |mem: &ChipMemory, i: usize| (mem.ranker.last[i].x[2], mem.ranker.last[i].x[4]);
        assert_eq!(x(&mem, 0), (0.88, 0.0));
        assert_eq!(x(&mem, 1), (0.0, 0.88));
        assert_eq!(x(&mem, 2), (0.0, 0.0));
        // "Always" is a sure yes; forgetting it leaves nothing.
        assert!(beliefs.pin(&about(&passed), 1_000_000));
        let _ = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), ctx(1));
        assert_eq!(x(&mem, 1), (1.0, 0.0));
        assert!(beliefs.forget(&about(&passed), 1_000_000));
        let _ = rank_quick_chips_from(&beliefs, &mut mem, pool, ctx(1));
        assert_eq!(x(&mem, 1), (0.0, 0.0));
    }

    #[test]
    fn a_chip_marked_wrong_is_never_shown() {
        let mut beliefs = Beliefs::default();
        let (top, other) = (chip("a", "Brief me", 9.0), chip("b", "Plan the week", 5.0));
        let mut mem = ChipMemory::default();
        let pool = vec![top.clone(), other];
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), ctx(1));
        assert_eq!(ids(&row), ["a", "b"]);
        beliefs.mark_wrong(&about(&top), 1_000_000);
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool, ctx(1));
        assert_eq!(ids(&row), ["b"]);
        let only = rank_quick_chips_from(&beliefs, &mut mem, vec![top], ctx(1));
        assert_eq!(only, Vec::new());
    }

    #[test]
    fn the_engines_numbers_move_a_picked_chip_up() {
        use crate::chip_store::{outcome_signals, shown_signals};
        let mut mem = ChipMemory::default();
        let mut beliefs = Beliefs::default();
        // Two plain chips: the person always takes the one scored lower.
        let (first, taken) = (chip("a", "Brief me", 9.0), chip("b", "Plan the week", 8.0));
        let pool = vec![first, taken.clone()];
        let mut t = 1_000_000;
        let mut shown = 0;
        while shown < 40 {
            t += 1;
            let at = RankCtx {
                now_ms: t,
                seed: t,
                ..ctx(t)
            };
            let row = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), at);
            if row.is_empty() {
                assert!(crate::chip_health::in_holdout(t));
                continue;
            }
            shown += 1;
            let mut told = shown_signals(&mut mem, "composer", ChipClient::App, &row, t);
            told.extend(outcome_signals(
                &mut mem,
                "composer",
                ChipClient::App,
                &taken,
                true,
                t,
            ));
            for s in &told {
                beliefs.apply(s);
            }
        }
        // Four days on, so the chip that was passed over is done resting.
        let at = RankCtx {
            now_ms: t + FATIGUE_WINDOW_MS + 24 * 60 * 60 * 1000,
            ..ctx(12345)
        };
        // Check the learned posterior mean directly (zero Thompson noise).
        let learned = mem.ranker.learned;
        mem.ranker.learned = 0;
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), at);
        assert_eq!(ids(&row), ["b", "a"], "{:?}", mem.ranker.weights());
        // With Thompson sampling active, the picked chip leads most draws.
        mem.ranker.learned = learned;
        let b_first = (10_000u64..10_050)
            .filter(|&seed| {
                let row =
                    rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), RankCtx { seed, ..at });
                row.first().is_some_and(|c| c.id == "b")
            })
            .count();
        assert!(
            b_first > 25,
            "expected b to lead majority of Thompson draws, got {b_first}/50 ({:?})",
            mem.ranker.weights()
        );
        // Same learned weights, nothing held about the chips ("Forget
        // everything"): the engine's own score decides again.
        mem.ranker.learned = 0;
        let row = rank_quick_chips_from(&Beliefs::default(), &mut mem, pool, at);
        assert_eq!(ids(&row), ["a", "b"], "{:?}", mem.ranker.weights());
    }

    #[test]
    fn propensity_is_logged_once_the_ranker_explores() {
        let mut mem = ChipMemory::default();
        mem.ranker.learned = 500;
        let pool = vec![
            chip("a", "Brief me", 5.0),
            chip("b", "Plan the week", 5.0),
            chip("c", "Show my photos", 5.0),
        ];
        let row = rank_quick_chips(&mut mem, pool, ctx(3));
        log_chips_shown(&mut mem, "composer", ChipClient::App, &row, 1);
        let shown = &mem.events[0].shown;
        assert_eq!(shown.len(), row.len());
        for s in shown {
            assert!(s.p > 0.0 && s.p <= 1.0, "{s:?}");
            assert_eq!(s.x.len(), DIMS);
        }
    }

    #[test]
    fn the_same_boundary_draws_the_same_row() {
        let mut mem = ChipMemory::default();
        mem.ranker.learned = 500;
        let pool: Vec<_> = [
            "Brief me",
            "Plan the week",
            "Show my photos",
            "Tidy downloads",
        ]
        .iter()
        .enumerate()
        .map(|(i, l)| chip(&format!("c{i}"), l, 5.0))
        .collect();
        let first = rank_quick_chips(&mut mem, pool.clone(), ctx(42));
        for _ in 0..5 {
            assert_eq!(rank_quick_chips(&mut mem, pool.clone(), ctx(42)), first);
        }
    }

    #[test]
    fn the_gate_waits_for_history_then_hides_hopeless_rows() {
        let mut mem = ChipMemory::default();
        let pool = vec![chip("a", "Brief me", 1.0)];
        mem.ranker.mean = vec![-9.0; DIMS];
        mem.ranker.rows = GATE_MIN_SHOWS - 1;
        mem.ranker.picks = 20;
        assert_eq!(rank_quick_chips(&mut mem, pool.clone(), ctx(1)).len(), 1);
        mem.ranker.rows = GATE_MIN_SHOWS;
        assert!(rank_quick_chips(&mut mem, pool, ctx(1)).is_empty());
    }

    #[test]
    fn an_old_model_shape_resets_to_the_prior() {
        let mut mem = ChipMemory::default();
        mem.ranker.mean = vec![1.0; 3];
        mem.ranker.rows = 9;
        let _ = rank_quick_chips(&mut mem, vec![chip("a", "Brief me", 1.0)], ctx(1));
        assert_eq!(mem.ranker.mean.len(), DIMS);
        assert_eq!(mem.ranker.rows, 9);
        assert_eq!(
            mem.ranker.label_policy,
            crate::chip_store::CHIP_LABEL_POLICY_VERSION
        );
    }

    fn shown_with_x(key: &str, slot: u8, x: Vec<f32>) -> crate::chip_store::ShownChip {
        crate::chip_store::ShownChip {
            key: key.into(),
            source: "pred".into(),
            slot,
            p: 1.0,
            x,
        }
    }

    #[test]
    fn picking_chip_updates_only_the_picked_chip_regardless_of_position() {
        let x0 = vec![1.0, 0.9, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0];
        let x1 = vec![1.0, 0.7, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.4, 0.0, 0.0, 0.0];
        let x2 = vec![1.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.6, 1.0, 0.0, 0.0];
        let x3 = vec![1.0, 0.3, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.8, 0.0, 1.0, 0.0];

        // Control: trained ONLY on x2 positive.
        let mut control = ChipRanker {
            rows: 1,
            picks: 1,
            ..Default::default()
        };
        control.learn(&x2, true, 1.0);

        // Picking slot 2 (3rd chip) must NOT penalize slots 0, 1, or 3.
        let row = [
            shown_with_x("k0", 0, x0.clone()),
            shown_with_x("k1", 1, x1.clone()),
            shown_with_x("k2", 2, x2.clone()),
            shown_with_x("k3", 3, x3.clone()),
        ];
        let mut actual = ChipRanker::default();
        learn_from_row(
            &mut actual,
            &mut SlotExam::default(),
            &row,
            Some(&ChipOutcome::Picked {
                key: "k2".into(),
                slot: 2,
                at: 100,
            }),
            false,
        );
        assert_eq!(
            actual, control,
            "pre-click and post-click chips must be unobserved"
        );

        // Same chip x2 picked in slot 0, slot 1, and slot 3 gives identical weights.
        let rows_by_slot: [Vec<crate::chip_store::ShownChip>; 4] = [
            vec![
                shown_with_x("k2", 0, x2.clone()),
                shown_with_x("k0", 1, x0.clone()),
                shown_with_x("k1", 2, x1.clone()),
                shown_with_x("k3", 3, x3.clone()),
            ],
            vec![
                shown_with_x("k0", 0, x0.clone()),
                shown_with_x("k2", 1, x2.clone()),
                shown_with_x("k1", 2, x1.clone()),
                shown_with_x("k3", 3, x3.clone()),
            ],
            row.to_vec(),
            vec![
                shown_with_x("k0", 0, x0),
                shown_with_x("k1", 1, x1),
                shown_with_x("k3", 2, x3),
                shown_with_x("k2", 3, x2),
            ],
        ];
        for (slot, shown) in rows_by_slot.iter().enumerate() {
            let mut r = ChipRanker::default();
            learn_from_row(
                &mut r,
                &mut SlotExam::default(),
                shown,
                Some(&ChipOutcome::Picked {
                    key: "k2".into(),
                    slot: slot as u8,
                    at: 100,
                }),
                false,
            );
            assert_eq!(r, control, "slot {slot} pick must be position-invariant");
        }
    }

    #[test]
    fn explicit_dismiss_is_full_negative_undo_leaves_none_and_ignored_row_is_order_independent() {
        let xa = vec![1.0, 0.8, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let xb = vec![1.0, 0.4, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.5, 0.0, 1.0, 0.0];
        let row_ab = vec![
            shown_with_x("a", 0, xa.clone()),
            shown_with_x("b", 1, xb.clone()),
        ];
        let row_ba = vec![
            shown_with_x("b", 0, xb.clone()),
            shown_with_x("a", 1, xa.clone()),
        ];

        // Explicit dismiss is a full negative (weight 1.0) on that chip only.
        let mut expected_dismiss = ChipRanker {
            rows: 1,
            ..Default::default()
        };
        expected_dismiss.learn(&xb, false, 1.0);
        let mut got_dismiss = ChipRanker::default();
        learn_from_row(
            &mut got_dismiss,
            &mut SlotExam::default(),
            &row_ab,
            Some(&ChipOutcome::Dismissed {
                key: "b".into(),
                slot: 1,
                at: 10,
            }),
            false,
        );
        assert_eq!(got_dismiss, expected_dismiss);

        // Temporary dismiss then Undo leaves zero negative update.
        let mut mem = ChipMemory::default();
        let c = chip("pred-a", "Brief me", 8.0);
        log_chips_shown(
            &mut mem,
            "composer",
            ChipClient::App,
            std::slice::from_ref(&c),
            1_000,
        );
        crate::chip_store::snooze_chip(&mut mem, &c, 1_001);
        crate::chip_store::set_row_aside(&mut mem, "composer", ChipClient::App);
        crate::chip_store::unsnooze_chip(&mut mem, &c);
        assert_eq!(mem.ranker.rows, 0);
        assert_eq!(mem.ranker.learned, 0);
        assert!(!crate::chip_store::chip_snoozed(&mem, &c, 1_002));

        // Ignored visible row teaches one weak update (0.1), identical regardless of order.
        let mut ign_ab = ChipRanker::default();
        learn_from_row(&mut ign_ab, &mut SlotExam::default(), &row_ab, None, false);
        let mut ign_ba = ChipRanker::default();
        learn_from_row(&mut ign_ba, &mut SlotExam::default(), &row_ba, None, false);
        assert_eq!(ign_ab.learned, 1);
        assert_eq!(ign_ab.rows, 1);
        for i in 0..DIMS {
            assert!((ign_ab.mean[i] - ign_ba.mean[i]).abs() < 1e-6);
            assert!((ign_ab.precision[i] - ign_ba.precision[i]).abs() < 1e-6);
        }

        // Empty/hidden row and expiry boundary checks.
        let mut empty_r = ChipRanker::default();
        learn_from_row(&mut empty_r, &mut SlotExam::default(), &[], None, false);
        assert_eq!((empty_r.rows, empty_r.learned), (0, 0));

        let mut exp_mem = ChipMemory::default();
        log_chips_shown(&mut exp_mem, "composer", ChipClient::App, &[c], 1_000);
        crate::chip_store::expire_chip_row(
            &mut exp_mem,
            "composer",
            ChipClient::App,
            1_000 + crate::chip_store::CHIP_ROW_EXPIRY_MS - 1,
        );
        assert_eq!(exp_mem.ranker.rows, 0, "not yet expired");
        crate::chip_store::expire_chip_row(
            &mut exp_mem,
            "composer",
            ChipClient::App,
            1_000 + crate::chip_store::CHIP_ROW_EXPIRY_MS,
        );
        assert_eq!(exp_mem.ranker.rows, 1, "expired once");
        crate::chip_store::expire_chip_row(
            &mut exp_mem,
            "composer",
            ChipClient::App,
            1_000 + crate::chip_store::CHIP_ROW_EXPIRY_MS * 2,
        );
        assert_eq!(exp_mem.ranker.rows, 1, "never double-counts");
    }

    #[test]
    fn label_policy_migration_rebuilds_from_labeled_events_or_resets_to_prior_without_touching_events(
    ) {
        let xa = vec![1.0, 0.8, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let xb = vec![1.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut mem = ChipMemory {
            version: 3,
            ..Default::default()
        };
        mem.ranker.label_policy = 0;
        mem.ranker.mean[0] = -99.0; // polluted legacy weights
        mem.events = vec![
            crate::chip_store::ChipEvent {
                at: 100,
                surface: "composer".into(),
                client: ChipClient::App,
                shown: vec![
                    shown_with_x("a", 0, xa.clone()),
                    shown_with_x("b", 1, xb.clone()),
                ],
                outcome: Some(ChipOutcome::Picked {
                    key: "b".into(),
                    slot: 1,
                    at: 110,
                }),
                ..Default::default()
            },
            // Unlabeled legacy event: must NOT be treated as ignored.
            crate::chip_store::ChipEvent {
                at: 200,
                surface: "composer".into(),
                client: ChipClient::App,
                shown: vec![shown_with_x("a", 0, xa)],
                ..Default::default()
            },
        ];
        // Preserve explicit dismissal in hits.
        mem.hits.push(crate::chips::ChipHit {
            key: "id:muted".into(),
            label: "Muted".into(),
            value: "Muted".into(),
            kind: ChipKind::Chat,
            uses: 0,
            typed_uses: 0,
            picks: 0,
            last_used_at: 0,
            hour_hits: vec![],
            successes: 0,
            failures: 0,
            context_tags: vec![],
            dismisses: 1,
            dismiss_hours: vec![],
            last_dismissed_at: 50,
        });
        let events_before = mem.events.clone();
        assert!(crate::chip_store::migrate_chip_memory_at(&mut mem, 9_000));
        assert_eq!(
            mem.events, events_before,
            "historical events must not be rewritten"
        );
        assert_eq!(
            mem.ranker.label_policy,
            crate::chip_store::CHIP_LABEL_POLICY_VERSION
        );
        assert_eq!(mem.ranker.rows, 1);
        assert_eq!(mem.ranker.picks, 1);
        assert_eq!(mem.hits[0].dismisses, 1);

        let mut expected = ChipRanker {
            rows: 1,
            picks: 1,
            ..Default::default()
        };
        expected.learn(&xb, true, 1.0);
        assert_eq!(mem.ranker, expected);
        assert!(
            !crate::chip_store::migrate_chip_memory_at(&mut mem, 9_001),
            "migration is idempotent"
        );

        // Without any retained labeled feature events, ranker resets cleanly to prior.
        let mut no_logs = ChipMemory {
            version: 3,
            ..Default::default()
        };
        no_logs.ranker.label_policy = 0;
        no_logs.ranker.mean[0] = -42.0;
        no_logs.hits = mem.hits.clone();
        assert!(crate::chip_store::migrate_chip_memory_at(
            &mut no_logs,
            9_000
        ));
        assert_eq!(no_logs.ranker, ChipRanker::default());
        assert_eq!(no_logs.hits[0].dismisses, 1);
    }

    #[test]
    fn shuffle_is_seeded_and_deterministic() {
        let mut a = vec![0usize, 1, 2];
        let mut pa = vec![0.1f32, 0.2, 0.3];
        let mut b = a.clone();
        let mut pb = pa.clone();
        shuffle_row(&mut a, &mut pa, 42);
        shuffle_row(&mut b, &mut pb, 42);
        assert_eq!(a, b);
        assert_eq!(pa, pb);
        // Same seed always decides the same way for a 3-chip row.
        assert_eq!(should_shuffle(7, 3), should_shuffle(7, 3));
        assert!(!should_shuffle(7, 1), "a single chip never shuffles");
    }

    #[test]
    fn slot_exam_theta_and_ips_clip_after_warmup() {
        let mut exam = SlotExam::default();
        assert_eq!(exam.ips_weight(0), 1.0);
        assert_eq!(exam.ips_weight(2), 1.0);
        for _ in 0..SHUFFLE_WARMUP {
            exam.note_shown(3);
            exam.note_pick(0); // slot 0 always picked → high θ_0
        }
        // Extra picks in slot 0, almost none in slot 2.
        for _ in 0..10 {
            exam.note_shown(3);
            exam.note_pick(0);
        }
        let t0 = exam.theta(0);
        let t2 = exam.theta(2);
        assert!(t0 > t2, "θ_0={t0} should exceed θ_2={t2}");
        let w2 = exam.ips_weight(2);
        assert!((IPS_W_MIN..=IPS_W_MAX).contains(&w2));
        assert!(w2 > 1.0, "later slot needs upweight, got {w2}");
        assert!((exam.ips_weight(0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn learn_from_row_applies_ips_weight_once_warm() {
        let x = vec![1.0, 0.9, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0];
        let shown = [shown_with_x("k", 2, x.clone())];
        let mut exam = SlotExam {
            rows: SHUFFLE_WARMUP,
            shows: [SHUFFLE_WARMUP, SHUFFLE_WARMUP, SHUFFLE_WARMUP],
            picks: [SHUFFLE_WARMUP, 0, 0],
        };
        let w = exam.ips_weight(2);
        assert!(w > 1.0);

        let mut expected = ChipRanker {
            rows: 1,
            picks: 1,
            ..Default::default()
        };
        expected.learn(&x, true, w);

        let mut actual = ChipRanker::default();
        learn_from_row(
            &mut actual,
            &mut exam,
            &shown,
            Some(&ChipOutcome::Picked {
                key: "k".into(),
                slot: 2,
                at: 1,
            }),
            true,
        );
        assert_eq!(actual, expected);
        assert_eq!(exam.picks[2], 1);
    }

    #[test]
    fn holdout_percent_is_unchanged_and_separate_from_shuffle() {
        assert_eq!(crate::chip_health::HOLDOUT_PERCENT, 5);
        assert_eq!(SHUFFLE_PERCENT, 8);
        assert_ne!(
            SHUFFLE_PERCENT,
            crate::chip_health::HOLDOUT_PERCENT,
            "shuffle slice must not reuse the no-chip holdout"
        );
    }

    #[test]
    fn a_pinned_custom_chip_outlasts_fatigue_the_gate_and_the_holdout() {
        let mut mem = ChipMemory::default();
        mem.custom.push(crate::chips::UserChip {
            id: "c1".into(),
            label: "Standup".into(),
            value: "Write my standup notes.".into(),
            pinned: true,
        });
        let pin = crate::chips::custom_chips_from_memory(&mem);
        let pool = || [four_and(&[]), pin.clone()].concat();
        for i in 0..6 {
            let surface = if i % 2 == 0 { "composer" } else { "home" };
            log_chips_shown(&mut mem, surface, ChipClient::App, &pin, 999_000 + i);
        }
        let row = rank_quick_chips(&mut mem, pool(), ctx(1));
        assert_eq!(ids(&row), ["custom:c1", "a", "b"]);
        // No shuffle moves it off the front.
        for seed in (0..200).filter(|s| !crate::chip_health::in_holdout(*s)) {
            let row = rank_quick_chips(&mut mem, pool(), ctx(seed));
            assert_eq!(row[0].id, "custom:c1", "seed {seed}");
        }

        let seed = (0..).find(|s| crate::chip_health::in_holdout(*s)).unwrap();
        let row = rank_quick_chips(&mut mem, pool(), ctx(seed));
        assert_eq!(ids(&row), ["custom:c1"]);
        assert!(row[0].primary);
        assert!(mem.events.iter().all(|e| !e.holdout));
        assert_eq!(mem.ranker.last.len(), 1);
        assert!(!row_shows(&mem, &pool(), ctx(seed)), "no habit is spent");

        (mem.ranker.rows, mem.ranker.picks) = (50, 25);
        mem.ranker.mean[0] = -20.0;
        let row = rank_quick_chips(&mut mem, pool(), ctx(1));
        assert_eq!(ids(&row), ["custom:c1"]);
    }
}
