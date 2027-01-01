//! Shared pure-Rust exponential decay, distinct-day counts, circular
//! time-of-day helpers, and compact shadow sequence state (`Decay3`,
//! `SeqState`, lag-1/lag-2 backoff).
//!
//! All functions accept explicit timestamps so tests run deterministically
//! with a fake clock. Half-lives and implicit-signal weights are engineering
//! defaults pending real single-user measurements.
//!
//! Live chip ranking stays on its existing 12-dimensional model until
//! promotion gates pass. These helpers feed shadow routing and a shadow
//! chip scorer only.

use std::collections::HashMap;
use std::f64::consts::TAU;

/// 30-day half-life for slow user habits.
pub const HABIT_HALF_LIFE_MS: u64 = 30 * 86_400_000;
/// 10-day half-life for notification attention (within 7–14 day default band).
pub const NOTIFY_HALF_LIFE_MS: u64 = 10 * 86_400_000;
/// 14-day half-life for routing outcomes.
pub const ROUTING_HALF_LIFE_MS: u64 = 14 * 86_400_000;
/// Short decay window (30 minutes).
pub const DECAY_SHORT_MS: u64 = 30 * 60 * 1_000;
/// Medium decay window (7 days).
pub const DECAY_MED_MS: u64 = 7 * 86_400_000;
/// Long decay window (30 days).
pub const DECAY_LONG_MS: u64 = 30 * 86_400_000;
/// Transition table half-life (7 days).
pub const TRANSITION_HALF_LIFE_MS: u64 = 7 * 86_400_000;
/// Prune weights below this on load/write.
pub const WEIGHT_FLOOR: f64 = 0.01;
/// Cap on sparse transition entries per table.
pub const TRANSITION_CAP: usize = 20_000;
/// Dirichlet smoothing for lag probabilities.
pub const LAG_ALPHA: f64 = 0.5;
/// Minimum decayed lag-2 pair count before falling back to lag-1.
pub const LAG2_MIN: f64 = 5.0;
/// Streak display cap used when normalizing.
pub const STREAK_CAP: u8 = 5;
/// Feature schema version for sequence snapshots written to decisions/shadow.
pub const FEATURE_SCHEMA_VERSION: u8 = 1;
/// Length of the fixed routing/chip feature vector.
pub const FEATURE_DIM: usize = 24;

/// Weight for explicit user signals (like/dislike, accept/dismiss, rating).
pub const WEIGHT_EXPLICIT: f64 = 1.0;
/// Weak implicit weight for a short-window re-ask.
pub const WEIGHT_IMPLICIT_REASK: f64 = 0.35;
/// Weak implicit weight for reverting an auto-changed setting within 10 min.
pub const WEIGHT_IMPLICIT_REVERT: f64 = 0.50;
/// Weak implicit weight for canceling an active run (turn-scoped only).
pub const WEIGHT_IMPLICIT_CANCEL: f64 = 0.25;
/// Weak implicit weight for a shown/delivered notification expiring untouched.
pub const WEIGHT_IMPLICIT_NOTIFY_IGNORE: f64 = 0.20;

/// Exponential decay: `weight * 2^(-elapsed_ms / half_life_ms)`.
///
/// Returns `0.0` for non-finite weights, negative weights, or a zero
/// half-life.
pub fn decay_weight(weight: f64, elapsed_ms: u64, half_life_ms: u64) -> f64 {
    if !weight.is_finite() || weight <= 0.0 || half_life_ms == 0 {
        return 0.0;
    }
    if elapsed_ms == 0 {
        return weight;
    }
    let out = weight * 0.5_f64.powf(elapsed_ms as f64 / half_life_ms as f64);
    if out.is_finite() {
        out
    } else {
        0.0
    }
}

/// Decayed feature accumulator matching the `features` table in `learning.sqlite`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FeatureState {
    pub yes: f64,
    pub no: f64,
    pub circ_sin: f64,
    pub circ_cos: f64,
    pub distinct_days: u32,
    pub last_day: i64,
    pub updated_ms: u64,
}

impl FeatureState {
    /// Total decayed observations (`yes + no`).
    pub fn observations(&self, now_ms: u64, half_life_ms: u64) -> f64 {
        let elapsed = now_ms.saturating_sub(self.updated_ms);
        decay_weight(self.yes + self.no, elapsed, half_life_ms)
    }

    /// Peak local hour (0..24) from the circular time-of-day sums, if non-zero.
    pub fn peak_hour(&self) -> Option<f64> {
        circular_peak_hour(self.circ_sin, self.circ_cos)
    }
}

fn decay_signed(value: f64, elapsed_ms: u64, half_life_ms: u64) -> f64 {
    if !value.is_finite() || half_life_ms == 0 {
        return 0.0;
    }
    if elapsed_ms == 0 {
        return value;
    }
    let out = value * 0.5_f64.powf(elapsed_ms as f64 / half_life_ms as f64);
    if out.is_finite() {
        out
    } else {
        0.0
    }
}

/// Apply one event into `state` using exponential decay.
///
/// Censored events pass `outcome = None` and never alter `yes` or `no`.
pub fn update_feature(
    state: &mut FeatureState,
    outcome: Option<bool>,
    weight: f64,
    local_hour: u8,
    local_day: i64,
    now_ms: u64,
    half_life_ms: u64,
) {
    let w = if weight.is_finite() && weight > 0.0 {
        weight
    } else {
        return;
    };
    let Some(pos) = outcome else {
        // Censored: never score as negative or positive.
        return;
    };
    if now_ms > state.updated_ms && state.updated_ms > 0 {
        let elapsed = now_ms - state.updated_ms;
        state.yes = decay_weight(state.yes, elapsed, half_life_ms);
        state.no = decay_weight(state.no, elapsed, half_life_ms);
        state.circ_sin = decay_signed(state.circ_sin, elapsed, half_life_ms);
        state.circ_cos = decay_signed(state.circ_cos, elapsed, half_life_ms);
    }
    if pos {
        state.yes += w;
    } else {
        state.no += w;
    }
    let angle = TAU * (f64::from(local_hour % 24) / 24.0);
    state.circ_sin += w * angle.sin();
    state.circ_cos += w * angle.cos();
    if state.distinct_days == 0 || local_day != state.last_day {
        state.distinct_days = state.distinct_days.saturating_add(1);
        state.last_day = local_day;
    }
    if now_ms > state.updated_ms {
        state.updated_ms = now_ms;
    }
}

/// Decay an existing transition weight and add `add_w`.
pub fn update_transition(
    weight_cur: f64,
    updated_ms: u64,
    add_w: f64,
    now_ms: u64,
    half_life_ms: u64,
) -> (f64, u64) {
    let elapsed = now_ms.saturating_sub(updated_ms);
    let base = if updated_ms > 0 {
        decay_weight(weight_cur, elapsed, half_life_ms)
    } else {
        weight_cur.max(0.0)
    };
    let add = if add_w.is_finite() && add_w > 0.0 {
        add_w
    } else {
        0.0
    };
    (base + add, updated_ms.max(now_ms))
}

/// Recover the mean local hour `[0.0, 24.0)` from circular sums.
pub fn circular_peak_hour(circ_sin: f64, circ_cos: f64) -> Option<f64> {
    if !circ_sin.is_finite() || !circ_cos.is_finite() {
        return None;
    }
    if circ_sin.hypot(circ_cos) < 1e-9 {
        return None;
    }
    let angle = circ_sin.atan2(circ_cos).rem_euclid(TAU);
    Some(angle / TAU * 24.0)
}

/// Circular local-time features: `(sin(2π h/24), cos(2π h/24))`.
pub fn circular_hour(local_hour: u8) -> (f32, f32) {
    let angle = TAU * (f64::from(local_hour % 24) / 24.0);
    (angle.sin() as f32, angle.cos() as f32)
}

/// Circular weekday features: `(sin(2π d/7), cos(2π d/7))` with `d` in 0..=6
/// (0 = Sunday, matching [`crate::learn::now::SituationalContext::weekday`]).
pub fn circular_weekday(weekday: u8) -> (f32, f32) {
    let angle = TAU * (f64::from(weekday % 7) / 7.0);
    (angle.sin() as f32, angle.cos() as f32)
}

/// Weekend flag for Sunday (0) or Saturday (6).
pub fn is_weekend(weekday: u8) -> bool {
    matches!(weekday % 7, 0 | 6)
}

/// Log-scaled gap in `[0, 1]`: `ln(1 + Δt_sec) / ln(1 + 7 days)`.
pub fn gap_feature(delta_ms: u64) -> f32 {
    let dt_sec = (delta_ms / 1_000) as f64;
    let denom = (1.0 + 7.0 * 86_400.0_f64).ln();
    if denom <= 0.0 {
        return 0.0;
    }
    ((1.0 + dt_sec).ln() / denom).clamp(0.0, 1.0) as f32
}

/// Normalize a streak to `[0, 1]` with the shared cap.
pub fn streak_feature(streak: u8) -> f32 {
    f32::from(streak.min(STREAK_CAP)) / f32::from(STREAK_CAP)
}

/// Three-scale lazy decay accumulator used by shadow sequence state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Decay3 {
    pub v: [f32; 3],
    pub at_ms: u64,
}

impl Decay3 {
    const HALF_LIVES: [u64; 3] = [DECAY_SHORT_MS, DECAY_MED_MS, DECAY_LONG_MS];

    /// Decay in place to `now_ms` without changing the semantic time base
    /// when `now_ms` is older than `at_ms` (late event / clock skew).
    pub fn decay_to(&mut self, now_ms: u64) {
        if self.at_ms == 0 || now_ms <= self.at_ms {
            return;
        }
        let elapsed = now_ms - self.at_ms;
        for (i, hl) in Self::HALF_LIVES.iter().enumerate() {
            let decayed = decay_weight(f64::from(self.v[i]), elapsed, *hl);
            self.v[i] = decayed as f32;
        }
        self.at_ms = now_ms;
    }

    /// Add `weight` at `event_ms`. Late events add a decayed contribution
    /// and never move `at_ms` backward.
    pub fn add(&mut self, weight: f32, event_ms: u64, now_ms: u64) {
        if !weight.is_finite() || weight <= 0.0 {
            return;
        }
        let observe_ms = now_ms.max(event_ms);
        self.decay_to(observe_ms);
        for (i, hl) in Self::HALF_LIVES.iter().enumerate() {
            let age = observe_ms.saturating_sub(event_ms);
            let w = decay_weight(f64::from(weight), age, *hl) as f32;
            self.v[i] = (self.v[i] + w).max(0.0);
        }
        if event_ms >= self.at_ms {
            self.at_ms = event_ms.max(self.at_ms);
        }
    }

    /// Short-scale count after decay (burstiness).
    pub fn short(&self, now_ms: u64) -> f32 {
        let mut c = *self;
        c.decay_to(now_ms);
        c.v[0]
    }
}

/// Per-key sequence counters plus sparse lag transitions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SeqState {
    pub yes: Decay3,
    pub no: Decay3,
    pub last_same_ms: u64,
    pub streak: u8,
    /// Previous action id in this conversation/run (0 = none).
    pub prev1: u32,
    /// Action before `prev1` (0 = none).
    pub prev2: u32,
    pub last_event_ms: u64,
    /// Lag-1 counts keyed by `(prev1, action)`.
    pub lag1: HashMap<(u32, u32), (f32, u64)>,
    /// Lag-1 outgoing totals keyed by `prev1`.
    pub lag1_out: HashMap<u32, (f32, u64)>,
    /// Lag-2 counts keyed by `(prev2, prev1, action)`.
    pub lag2: HashMap<(u32, u32, u32), (f32, u64)>,
    /// Lag-2 outgoing totals keyed by `(prev2, prev1)`.
    pub lag2_out: HashMap<(u32, u32), (f32, u64)>,
    /// Marginal action counts.
    pub marginal: HashMap<u32, (f32, u64)>,
    pub marginal_total: (f32, u64),
}

impl SeqState {
    /// Apply a settled (non-censored) outcome. Censored callers must skip.
    pub fn observe(
        &mut self,
        action: u32,
        positive: bool,
        weight: f32,
        event_ms: u64,
        now_ms: u64,
        k_candidates: u32,
    ) {
        if !weight.is_finite() || weight <= 0.0 || action == 0 {
            return;
        }
        if positive {
            self.yes.add(weight, event_ms, now_ms);
            if self.last_same_ms > 0 && event_ms >= self.last_same_ms {
                self.streak = self.streak.saturating_add(1).min(STREAK_CAP);
            } else {
                self.streak = 1;
            }
        } else {
            self.no.add(weight, event_ms, now_ms);
            self.streak = 0;
        }
        self.last_same_ms = event_ms;

        // Transition updates use the previous pair, then rotate history.
        if self.prev1 != 0 {
            self.bump_lag1(self.prev1, action, weight, event_ms, now_ms);
            if self.prev2 != 0 {
                self.bump_lag2(self.prev2, self.prev1, action, weight, event_ms, now_ms);
            }
        }
        self.bump_marginal(action, weight, event_ms, now_ms);
        let _ = k_candidates; // reserved for callers that validate K
        self.prev2 = self.prev1;
        self.prev1 = action;
        if event_ms >= self.last_event_ms {
            self.last_event_ms = event_ms;
        }
        self.prune();
    }

    fn bump_lag1(&mut self, prev: u32, action: u32, weight: f32, event_ms: u64, now_ms: u64) {
        let e = self.lag1.entry((prev, action)).or_insert((0.0, 0));
        let (w, t) = update_transition(f64::from(e.0), e.1, f64::from(weight), now_ms.max(event_ms), TRANSITION_HALF_LIFE_MS);
        *e = (w as f32, t);
        let o = self.lag1_out.entry(prev).or_insert((0.0, 0));
        let (ow, ot) = update_transition(f64::from(o.0), o.1, f64::from(weight), now_ms.max(event_ms), TRANSITION_HALF_LIFE_MS);
        *o = (ow as f32, ot);
    }

    fn bump_lag2(
        &mut self,
        prev2: u32,
        prev1: u32,
        action: u32,
        weight: f32,
        event_ms: u64,
        now_ms: u64,
    ) {
        let e = self.lag2.entry((prev2, prev1, action)).or_insert((0.0, 0));
        let (w, t) = update_transition(f64::from(e.0), e.1, f64::from(weight), now_ms.max(event_ms), TRANSITION_HALF_LIFE_MS);
        *e = (w as f32, t);
        let o = self.lag2_out.entry((prev2, prev1)).or_insert((0.0, 0));
        let (ow, ot) = update_transition(f64::from(o.0), o.1, f64::from(weight), now_ms.max(event_ms), TRANSITION_HALF_LIFE_MS);
        *o = (ow as f32, ot);
    }

    fn bump_marginal(&mut self, action: u32, weight: f32, event_ms: u64, now_ms: u64) {
        let e = self.marginal.entry(action).or_insert((0.0, 0));
        let (w, t) = update_transition(f64::from(e.0), e.1, f64::from(weight), now_ms.max(event_ms), TRANSITION_HALF_LIFE_MS);
        *e = (w as f32, t);
        let (tw, tt) = update_transition(
            f64::from(self.marginal_total.0),
            self.marginal_total.1,
            f64::from(weight),
            now_ms.max(event_ms),
            TRANSITION_HALF_LIFE_MS,
        );
        self.marginal_total = (tw as f32, tt);
    }

    fn prune(&mut self) {
        prune_map(&mut self.lag1, TRANSITION_CAP);
        prune_map(&mut self.lag1_out, TRANSITION_CAP);
        prune_map(&mut self.lag2, TRANSITION_CAP);
        prune_map(&mut self.lag2_out, TRANSITION_CAP);
        prune_map(&mut self.marginal, TRANSITION_CAP);
    }

    /// Lag-2 → lag-1 → marginal backoff probability for `action`.
    pub fn predict(&self, action: u32, k_candidates: u32, now_ms: u64) -> f32 {
        let k = k_candidates.max(1) as f64;
        if self.prev1 != 0 && self.prev2 != 0 {
            if let Some(p) = self.lag2_prob(action, k, now_ms) {
                return p;
            }
        }
        if self.prev1 != 0 {
            if let Some(p) = self.lag1_prob(action, k, now_ms) {
                return p;
            }
        }
        self.marginal_prob(action, k, now_ms)
    }

    fn lag2_prob(&self, action: u32, k: f64, now_ms: u64) -> Option<f32> {
        let out = self.lag2_out.get(&(self.prev2, self.prev1))?;
        let out_w = decay_weight(f64::from(out.0), now_ms.saturating_sub(out.1), TRANSITION_HALF_LIFE_MS);
        if out_w < LAG2_MIN {
            return None;
        }
        let hit = self
            .lag2
            .get(&(self.prev2, self.prev1, action))
            .map(|(w, t)| decay_weight(f64::from(*w), now_ms.saturating_sub(*t), TRANSITION_HALF_LIFE_MS))
            .unwrap_or(0.0);
        Some(((hit + LAG_ALPHA) / (out_w + LAG_ALPHA * k)) as f32)
    }

    fn lag1_prob(&self, action: u32, k: f64, now_ms: u64) -> Option<f32> {
        let out = self.lag1_out.get(&self.prev1)?;
        let out_w = decay_weight(f64::from(out.0), now_ms.saturating_sub(out.1), TRANSITION_HALF_LIFE_MS);
        if out_w <= 0.0 {
            return None;
        }
        let hit = self
            .lag1
            .get(&(self.prev1, action))
            .map(|(w, t)| decay_weight(f64::from(*w), now_ms.saturating_sub(*t), TRANSITION_HALF_LIFE_MS))
            .unwrap_or(0.0);
        Some(((hit + LAG_ALPHA) / (out_w + LAG_ALPHA * k)) as f32)
    }

    fn marginal_prob(&self, action: u32, k: f64, now_ms: u64) -> f32 {
        let total = decay_weight(
            f64::from(self.marginal_total.0),
            now_ms.saturating_sub(self.marginal_total.1),
            TRANSITION_HALF_LIFE_MS,
        );
        let hit = self
            .marginal
            .get(&action)
            .map(|(w, t)| decay_weight(f64::from(*w), now_ms.saturating_sub(*t), TRANSITION_HALF_LIFE_MS))
            .unwrap_or(0.0);
        ((hit + LAG_ALPHA) / (total + LAG_ALPHA * k)) as f32
    }
}

fn prune_map<K: Eq + std::hash::Hash + Copy>(map: &mut HashMap<K, (f32, u64)>, cap: usize) {
    map.retain(|_, (w, _)| (*w as f64) >= WEIGHT_FLOOR);
    if map.len() <= cap {
        return;
    }
    let mut entries: Vec<(K, f32)> = map.iter().map(|(k, (w, _))| (*k, *w)).collect();
    entries.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let drop_n = map.len() - cap;
    for (k, _) in entries.into_iter().take(drop_n) {
        map.remove(&k);
    }
}

/// Fixed-size, versioned feature snapshot for shadow predictions.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureSnapshot {
    pub schema: u8,
    pub values: [f32; FEATURE_DIM],
}

impl Default for FeatureSnapshot {
    fn default() -> Self {
        Self {
            schema: FEATURE_SCHEMA_VERSION,
            values: [0.0; FEATURE_DIM],
        }
    }
}

impl FeatureSnapshot {
    pub fn as_slice(&self) -> &[f32] {
        &self.values
    }

    /// Serialize without raw text — ids and floats only.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"schema\":{},\"v\":[{}]}}",
            self.schema,
            self.values
                .iter()
                .map(|x| {
                    if x.is_finite() {
                        format!("{x:.6}")
                    } else {
                        "0".into()
                    }
                })
                .collect::<Vec<_>>()
                .join(",")
        )
    }
}

/// Indices into [`FeatureSnapshot::values`].
pub mod feat {
    pub const FAIL_STREAK: usize = 0;
    pub const EDIT_FAIL_STREAK: usize = 1;
    pub const RETRY_STREAK: usize = 2;
    pub const TOOL_MISS: usize = 3;
    pub const LAST_OUTCOME: usize = 4;
    pub const REASK: usize = 5;
    pub const REVERT: usize = 6;
    pub const CANCEL: usize = 7;
    pub const HOUR_SIN: usize = 8;
    pub const HOUR_COS: usize = 9;
    pub const WEEKDAY_SIN: usize = 10;
    pub const WEEKDAY_COS: usize = 11;
    pub const WEEKEND: usize = 12;
    pub const LAG_TURN: usize = 13;
    pub const LAG_FAIL: usize = 14;
    pub const ACTIVE_GAME: usize = 15;
    pub const ACTIVE_PRINT: usize = 16;
    pub const YES_SHORT: usize = 17;
    pub const NO_SHORT: usize = 18;
    pub const BURST: usize = 19;
    pub const LAG1_P: usize = 20;
    pub const LAG2_P: usize = 21;
    pub const STREAK: usize = 22;
    pub const VALID: usize = 23;
}

/// Inputs used to build a routing/chip feature snapshot (all pre-decision).
#[derive(Debug, Clone, Default)]
pub struct SnapshotInput {
    pub fail_streak: u8,
    pub edit_fail_streak: u8,
    pub retry_streak: u8,
    pub tool_miss_streak: u8,
    /// Last settled outcome in class: 1.0 success, 0.0 failure, 0.5 unknown.
    pub last_outcome: f32,
    pub reask_weight: f32,
    pub revert_weight: f32,
    pub cancel_weight: f32,
    pub local_hour: u8,
    pub weekday: u8,
    pub lag_turn_ms: u64,
    pub lag_fail_ms: u64,
    pub active_game: bool,
    pub active_print: bool,
    pub yes_short: f32,
    pub no_short: f32,
    pub burst: f32,
    pub lag1_p: f32,
    pub lag2_p: f32,
    pub streak: u8,
    pub valid: bool,
}

/// Build a bounded, normalized feature snapshot from pre-decision inputs.
pub fn build_snapshot(input: &SnapshotInput) -> FeatureSnapshot {
    let (hs, hc) = circular_hour(input.local_hour);
    let (ws, wc) = circular_weekday(input.weekday);
    let mut snap = FeatureSnapshot::default();
    snap.values[feat::FAIL_STREAK] = streak_feature(input.fail_streak);
    snap.values[feat::EDIT_FAIL_STREAK] = streak_feature(input.edit_fail_streak);
    snap.values[feat::RETRY_STREAK] = streak_feature(input.retry_streak);
    snap.values[feat::TOOL_MISS] = streak_feature(input.tool_miss_streak);
    snap.values[feat::LAST_OUTCOME] = input.last_outcome.clamp(0.0, 1.0);
    snap.values[feat::REASK] = input.reask_weight.clamp(0.0, 1.0);
    snap.values[feat::REVERT] = input.revert_weight.clamp(0.0, 1.0);
    snap.values[feat::CANCEL] = input.cancel_weight.clamp(0.0, 1.0);
    snap.values[feat::HOUR_SIN] = hs;
    snap.values[feat::HOUR_COS] = hc;
    snap.values[feat::WEEKDAY_SIN] = ws;
    snap.values[feat::WEEKDAY_COS] = wc;
    snap.values[feat::WEEKEND] = if is_weekend(input.weekday) { 1.0 } else { 0.0 };
    snap.values[feat::LAG_TURN] = gap_feature(input.lag_turn_ms);
    snap.values[feat::LAG_FAIL] = gap_feature(input.lag_fail_ms);
    snap.values[feat::ACTIVE_GAME] = if input.active_game { 1.0 } else { 0.0 };
    snap.values[feat::ACTIVE_PRINT] = if input.active_print { 1.0 } else { 0.0 };
    snap.values[feat::YES_SHORT] = input.yes_short.clamp(0.0, 8.0) / 8.0;
    snap.values[feat::NO_SHORT] = input.no_short.clamp(0.0, 8.0) / 8.0;
    snap.values[feat::BURST] = input.burst.clamp(0.0, 8.0) / 8.0;
    snap.values[feat::LAG1_P] = input.lag1_p.clamp(0.0, 1.0);
    snap.values[feat::LAG2_P] = input.lag2_p.clamp(0.0, 1.0);
    snap.values[feat::STREAK] = streak_feature(input.streak);
    snap.values[feat::VALID] = if input.valid { 1.0 } else { 0.0 };
    for v in &mut snap.values {
        if !v.is_finite() {
            *v = 0.0;
        }
    }
    snap
}

/// Sequence-aware ramp weight: 0 below 20, rises to 1 at 40.
pub fn sequence_ramp_weight(settled: u32) -> f64 {
    crate::learn::calibration::ramp_weight(f64::from(settled), 20.0, 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_decay_exact_half_lives() {
        let w = 16.0;
        assert!((decay_weight(w, 0, HABIT_HALF_LIFE_MS) - 16.0).abs() < 1e-12);
        assert!((decay_weight(w, HABIT_HALF_LIFE_MS, HABIT_HALF_LIFE_MS) - 8.0).abs() < 1e-12);
        assert!((decay_weight(w, 2 * HABIT_HALF_LIFE_MS, HABIT_HALF_LIFE_MS) - 4.0).abs() < 1e-12);
        assert_eq!(decay_weight(w, 1_000, 0), 0.0);
        assert_eq!(decay_weight(f64::NAN, 1_000, HABIT_HALF_LIFE_MS), 0.0);
    }

    #[test]
    fn distinct_days_and_circular_wraparound() {
        let mut s = FeatureState::default();
        let day = 86_400_000u64;
        update_feature(&mut s, Some(true), 1.0, 23, 10, 10 * day, HABIT_HALF_LIFE_MS);
        assert_eq!(s.distinct_days, 1);
        update_feature(
            &mut s,
            Some(true),
            1.0,
            23,
            10,
            10 * day + 60_000,
            HABIT_HALF_LIFE_MS,
        );
        assert_eq!(s.distinct_days, 1);
        update_feature(&mut s, Some(true), 2.0, 1, 11, 11 * day, HABIT_HALF_LIFE_MS);
        assert_eq!(s.distinct_days, 2);
        let peak = s.peak_hour().unwrap();
        assert!(peak < 0.2 || peak > 23.8, "expected ~00:00, got {peak}");
    }

    #[test]
    fn censored_event_leaves_yes_and_no_untouched() {
        let mut s = FeatureState::default();
        update_feature(&mut s, Some(true), 2.0, 9, 1, 1_000, HABIT_HALF_LIFE_MS);
        update_feature(&mut s, None, 1.0, 10, 2, 1_000, HABIT_HALF_LIFE_MS);
        assert!((s.yes - 2.0).abs() < 1e-12);
        assert_eq!(s.no, 0.0);
        assert_eq!(s.distinct_days, 1);
    }

    #[test]
    fn transition_weight_decays_and_accumulates() {
        let (w1, t1) = update_transition(0.0, 0, 2.0, 1_000, ROUTING_HALF_LIFE_MS);
        assert!((w1 - 2.0).abs() < 1e-12);
        let (w2, t2) =
            update_transition(w1, t1, 1.0, t1 + ROUTING_HALF_LIFE_MS, ROUTING_HALF_LIFE_MS);
        assert!((w2 - 2.0).abs() < 1e-12);
        assert_eq!(t2, t1 + ROUTING_HALF_LIFE_MS);
    }

    #[test]
    fn decay3_halves_at_each_half_life() {
        let mut d = Decay3::default();
        d.add(8.0, 1_000, 1_000);
        assert!((d.v[0] - 8.0).abs() < 1e-5);
        d.decay_to(1_000 + DECAY_SHORT_MS);
        assert!((d.v[0] - 4.0).abs() < 1e-4);
        d.decay_to(1_000 + DECAY_SHORT_MS + DECAY_MED_MS);
        // Medium scale also decayed from the second call.
        assert!(d.v[1] < 8.0);
    }

    #[test]
    fn late_event_does_not_move_at_ms_backward() {
        let mut d = Decay3::default();
        d.add(1.0, 10_000, 10_000);
        assert_eq!(d.at_ms, 10_000);
        d.add(1.0, 5_000, 10_000);
        assert_eq!(d.at_ms, 10_000);
        assert!(d.v[0] > 1.0);
    }

    #[test]
    fn lag_backoff_and_probabilities_sum_near_one() {
        let mut s = SeqState::default();
        let now = 1_000u64;
        // Build history: 1 → 2 → 3 twice so lag-2 has support.
        for step in [1u32, 2, 3, 1, 2, 3, 1, 2] {
            s.observe(step, true, 1.0, now + u64::from(step) * 10, now + 100, 3);
        }
        // After last observe prev1=2, prev2=1; predict next=3 with lag-2 support.
        let p3 = s.predict(3, 3, now + 100);
        let p1 = s.predict(1, 3, now + 100);
        let p2 = s.predict(2, 3, now + 100);
        let sum = p1 + p2 + p3;
        assert!((sum - 1.0).abs() < 0.05, "sum={sum} p=({p1},{p2},{p3})");
        assert!(p3 > p1 && p3 > p2);
    }

    #[test]
    fn midnight_and_sunday_monday_are_continuous() {
        let (s23, c23) = circular_hour(23);
        let (s0, c0) = circular_hour(0);
        let (s1, c1) = circular_hour(1);
        let d_mid = (s23 - s0).hypot(c23 - c0);
        let d_far = (s23 - s1).hypot(c23 - c1);
        assert!(d_mid < d_far + 0.2);
        let (ws0, wc0) = circular_weekday(0); // Sunday
        let (ws1, wc1) = circular_weekday(1); // Monday
        let (ws6, wc6) = circular_weekday(6); // Saturday
        let d_sun_mon = (ws0 - ws1).hypot(wc0 - wc1);
        let d_sat_sun = (ws6 - ws0).hypot(wc6 - wc0);
        assert!(d_sun_mon < 1.1);
        assert!(d_sat_sun < 1.1);
        assert!(is_weekend(0) && is_weekend(6) && !is_weekend(1));
    }

    #[test]
    fn streak_caps_at_five_and_snapshot_is_bounded() {
        assert_eq!(streak_feature(9), 1.0);
        assert_eq!(streak_feature(0), 0.0);
        let snap = build_snapshot(&SnapshotInput {
            fail_streak: 9,
            edit_fail_streak: 2,
            retry_streak: 1,
            tool_miss_streak: 3,
            last_outcome: 0.0,
            reask_weight: WEIGHT_IMPLICIT_REASK as f32,
            revert_weight: 0.0,
            cancel_weight: WEIGHT_IMPLICIT_CANCEL as f32,
            local_hour: 23,
            weekday: 6,
            lag_turn_ms: 60_000,
            lag_fail_ms: 3_600_000,
            active_game: true,
            active_print: false,
            yes_short: 2.0,
            no_short: 1.0,
            burst: 2.0,
            lag1_p: 0.4,
            lag2_p: 0.5,
            streak: 9,
            valid: true,
        });
        assert_eq!(snap.schema, FEATURE_SCHEMA_VERSION);
        assert_eq!(snap.values[feat::FAIL_STREAK], 1.0);
        assert_eq!(snap.values[feat::STREAK], 1.0);
        assert_eq!(snap.values[feat::WEEKEND], 1.0);
        assert_eq!(snap.values[feat::ACTIVE_GAME], 1.0);
        assert!(snap.to_json().contains("\"schema\":1"));
        assert!(!snap.to_json().contains("Help me pick"));
    }

    #[test]
    fn sequence_ramp_weight_boundaries() {
        assert_eq!(sequence_ramp_weight(0), 0.0);
        assert_eq!(sequence_ramp_weight(19), 0.0);
        assert!((sequence_ramp_weight(20) - 0.0).abs() < 1e-12);
        assert!((sequence_ramp_weight(30) - 0.5).abs() < 1e-12);
        assert!((sequence_ramp_weight(40) - 1.0).abs() < 1e-12);
        assert_eq!(sequence_ramp_weight(100), 1.0);
    }
}
