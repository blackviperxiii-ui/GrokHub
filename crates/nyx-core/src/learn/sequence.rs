//! Shared pure-Rust exponential decay, distinct-day counts, and circular
//! time-of-day feature helpers.
//!
//! All functions accept explicit timestamps so tests run deterministically
//! with a fake clock. Half-lives and implicit-signal weights are engineering
//! defaults pending real single-user measurements.

use std::f64::consts::TAU;

/// 30-day half-life for slow user habits.
pub const HABIT_HALF_LIFE_MS: u64 = 30 * 86_400_000;
/// 10-day half-life for notification attention (within 7–14 day default band).
pub const NOTIFY_HALF_LIFE_MS: u64 = 10 * 86_400_000;
/// 14-day half-life for routing outcomes.
pub const ROUTING_HALF_LIFE_MS: u64 = 14 * 86_400_000;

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
        // 23:00 on day 10
        update_feature(
            &mut s,
            Some(true),
            1.0,
            23,
            10,
            10 * day,
            HABIT_HALF_LIFE_MS,
        );
        assert_eq!(s.distinct_days, 1);
        // Same day again does not increment distinct_days.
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
        // 01:00 on day 11 wraps around midnight to peak ~0.0.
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
}
