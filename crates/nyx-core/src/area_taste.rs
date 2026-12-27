//! Discounted Beta-Bernoulli taste per Pulse area.
//!
//! Each area keeps success and failure mass. Daily decay `γ = 0.97` pulls a
//! neglected area back toward the Beta(1, 1) prior. Graded rewards from
//! explicit and implicit card signals update the mass. Thompson samples from
//! these posteriors pick wildcard slots.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::interests::InterestSignal;

/// Prior successes and failures (undiscounted).
pub const PRIOR: f64 = 1.0;
/// Daily decay toward the prior. Half-life is about 23 days.
pub const GAMMA: f64 = 0.97;
const DAY_MS: u64 = 86_400_000;
/// Areas with fewer than this many impressions in 14 days skip negative implicit updates.
pub const MIN_IMPRESSIONS_14D: u32 = 3;
pub const IMPRESSION_WINDOW_MS: u64 = 14 * DAY_MS;
pub const LOCK_IN_WINDOW_MS: u64 = 7 * DAY_MS;
/// One area above this share of 7-day impressions trips the lock-in breaker.
pub const LOCK_IN_SHARE: f64 = 0.40;
pub const LOCK_IN_PAGES: u8 = 3;

/// Per-area Beta mass. Missing fields load as the prior.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AreaBeta {
    #[serde(default)]
    pub s: f64,
    #[serde(default)]
    pub f: f64,
    #[serde(default)]
    pub last_ms: u64,
    /// Impression timestamps in the last 14 days.
    #[serde(default)]
    pub impressions_ms: Vec<u64>,
}

impl Default for AreaBeta {
    fn default() -> Self {
        Self {
            s: 0.0,
            f: 0.0,
            last_ms: 0,
            impressions_ms: Vec::new(),
        }
    }
}

impl AreaBeta {
    pub fn alpha(&self) -> f64 {
        PRIOR + self.s.max(0.0)
    }

    pub fn beta(&self) -> f64 {
        PRIOR + self.f.max(0.0)
    }

    pub fn mean(&self) -> f64 {
        let a = self.alpha();
        a / (a + self.beta())
    }

    /// Pull mass toward the prior by `γ` per elapsed day.
    pub fn decay(&mut self, now_ms: u64) {
        if self.last_ms == 0 || now_ms <= self.last_ms {
            if self.last_ms == 0 {
                self.last_ms = now_ms;
            }
            return;
        }
        let days = (now_ms - self.last_ms) as f64 / DAY_MS as f64;
        if days <= 0.0 {
            return;
        }
        let factor = GAMMA.powf(days);
        self.s *= factor;
        self.f *= factor;
        self.last_ms = now_ms;
        self.impressions_ms
            .retain(|t| now_ms.saturating_sub(*t) <= IMPRESSION_WINDOW_MS);
    }

    pub fn impressions_in(&self, now_ms: u64, window_ms: u64) -> u32 {
        self.impressions_ms
            .iter()
            .filter(|t| now_ms.saturating_sub(**t) <= window_ms)
            .count() as u32
    }

    pub fn note_impression(&mut self, now_ms: u64) {
        self.impressions_ms.push(now_ms);
        self.impressions_ms
            .retain(|t| now_ms.saturating_sub(*t) <= IMPRESSION_WINDOW_MS);
        if self.impressions_ms.len() > 80 {
            let drop = self.impressions_ms.len() - 80;
            self.impressions_ms.drain(..drop);
        }
    }

    /// Graded Bernoulli update: reward 1 is a full success, 0 a full failure.
    pub fn observe(&mut self, reward: f64, now_ms: u64) {
        self.decay(now_ms);
        let r = reward.clamp(0.0, 1.0);
        self.s += r;
        self.f += 1.0 - r;
        self.last_ms = now_ms;
    }
}

/// Reward for a Pulse interest signal.
pub fn signal_reward(signal: InterestSignal) -> f64 {
    match signal {
        InterestSignal::MoreLikeThis | InterestSignal::Saved => 1.0,
        InterestSignal::Accepted => 0.9,
        InterestSignal::Opened => 0.7,
        InterestSignal::Dismissed => 0.1,
        InterestSignal::NotInterested => 0.0,
    }
}

/// Implicit bounce (opened then left quickly).
pub const BOUNCE_REWARD: f64 = 0.35;
/// Dwell-qualified look.
pub const DWELL_REWARD: f64 = 0.7;

/// True when a negative implicit update is allowed.
pub fn implicit_negative_ok(beta: &AreaBeta, now_ms: u64) -> bool {
    beta.impressions_in(now_ms, IMPRESSION_WINDOW_MS) >= MIN_IMPRESSIONS_14D
}

pub fn decay_all(map: &mut BTreeMap<String, AreaBeta>, now_ms: u64) {
    for beta in map.values_mut() {
        beta.decay(now_ms);
    }
}

pub fn note_impression(map: &mut BTreeMap<String, AreaBeta>, area: &str, now_ms: u64) {
    if area.is_empty() {
        return;
    }
    let beta = map.entry(area.to_string()).or_default();
    beta.decay(now_ms);
    beta.note_impression(now_ms);
}

/// Record a graded reward for `area`. Negative implicit rewards skip areas
/// still under the impression floor.
pub fn observe_area(
    map: &mut BTreeMap<String, AreaBeta>,
    area: &str,
    reward: f64,
    implicit: bool,
    now_ms: u64,
) {
    if area.is_empty() {
        return;
    }
    let beta = map.entry(area.to_string()).or_default();
    beta.decay(now_ms);
    if implicit && reward < 0.5 && !implicit_negative_ok(beta, now_ms) {
        return;
    }
    beta.observe(reward, now_ms);
}

/// One area holds more than [`LOCK_IN_SHARE`] of 7-day impressions.
pub fn locked_in(map: &BTreeMap<String, AreaBeta>, now_ms: u64) -> bool {
    let mut total = 0u32;
    let mut top = 0u32;
    for beta in map.values() {
        let n = beta.impressions_in(now_ms, LOCK_IN_WINDOW_MS);
        total = total.saturating_add(n);
        top = top.max(n);
    }
    total >= 5 && (top as f64) / (total as f64) > LOCK_IN_SHARE
}

/// Deterministic xorshift so a page rank is stable for a given seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

fn gamma_sample(shape: f64, rng: &mut Rng) -> f64 {
    let shape = shape.max(1e-6);
    if shape < 1.0 {
        let u = rng.unit().max(1e-12);
        return gamma_sample(shape + 1.0, rng) * u.powf(1.0 / shape);
    }
    let d = shape - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    loop {
        let mut x;
        let mut v;
        loop {
            // Box-Muller
            let u1 = rng.unit().max(1e-12);
            let u2 = rng.unit();
            x = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
            v = 1.0 + c * x;
            if v > 0.0 {
                break;
            }
        }
        v = v * v * v;
        let u = rng.unit().max(1e-12);
        if u < 1.0 - 0.0331 * (x * x) * (x * x) {
            return d * v;
        }
        if u.ln() < 0.5 * x * x + d * (1.0 - v + v.ln()) {
            return d * v;
        }
    }
}

/// Thompson sample from Beta(α, β).
pub fn thompson(beta: &AreaBeta, rng: &mut Rng) -> f64 {
    let x = gamma_sample(beta.alpha(), rng);
    let y = gamma_sample(beta.beta(), rng);
    let denom = x + y;
    if denom <= 0.0 {
        0.5
    } else {
        x / denom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    #[test]
    fn daily_decay_moves_mass_toward_the_prior() {
        let mut beta = AreaBeta::default();
        beta.observe(1.0, T0);
        beta.observe(1.0, T0);
        let before = beta.s;
        beta.decay(T0 + DAY_MS);
        assert!(beta.s < before);
        assert!((beta.s - before * GAMMA).abs() < 1e-9);
        let mut neglected = AreaBeta {
            s: 8.0,
            f: 1.0,
            last_ms: T0,
            impressions_ms: Vec::new(),
        };
        neglected.decay(T0 + 23 * DAY_MS);
        assert!(neglected.mean() < 0.80, "{}", neglected.mean());
        assert!(neglected.mean() > 0.5, "{}", neglected.mean());
    }

    #[test]
    fn graded_rewards_match_the_card_signals() {
        assert_eq!(signal_reward(InterestSignal::MoreLikeThis), 1.0);
        assert_eq!(signal_reward(InterestSignal::Saved), 1.0);
        assert_eq!(signal_reward(InterestSignal::Accepted), 0.9);
        assert_eq!(signal_reward(InterestSignal::Opened), 0.7);
        assert_eq!(BOUNCE_REWARD, 0.35);
        assert_eq!(signal_reward(InterestSignal::Dismissed), 0.1);
        assert_eq!(signal_reward(InterestSignal::NotInterested), 0.0);
        assert_eq!(DWELL_REWARD, 0.7);
    }

    #[test]
    fn under_three_impressions_skip_negative_implicit() {
        let mut map = BTreeMap::new();
        observe_area(&mut map, "gaming", BOUNCE_REWARD, true, T0);
        let beta = map.get("gaming").expect("area");
        assert_eq!(beta.s, 0.0);
        assert_eq!(beta.f, 0.0);
        note_impression(&mut map, "gaming", T0);
        note_impression(&mut map, "gaming", T0 + 1);
        note_impression(&mut map, "gaming", T0 + 2);
        observe_area(&mut map, "gaming", BOUNCE_REWARD, true, T0 + 3);
        let beta = map.get("gaming").expect("area");
        assert!(beta.f > 0.0);
    }

    #[test]
    fn lock_in_trips_when_one_area_owns_most_of_the_week() {
        let mut map = BTreeMap::new();
        for i in 0..6 {
            note_impression(&mut map, "tech", T0 + i);
        }
        for i in 0..3 {
            note_impression(&mut map, "food", T0 + 10 + i);
        }
        assert!(locked_in(&map, T0 + 20));
        let mut mixed = BTreeMap::new();
        for area in ["tech", "food", "gaming", "science"] {
            note_impression(&mut mixed, area, T0);
            note_impression(&mut mixed, area, T0 + 1);
        }
        assert!(!locked_in(&mixed, T0 + 5));
    }

    #[test]
    fn thompson_prefers_the_stronger_area_on_a_fixed_seed() {
        let strong = AreaBeta {
            s: 12.0,
            f: 1.0,
            last_ms: T0,
            impressions_ms: Vec::new(),
        };
        let weak = AreaBeta {
            s: 1.0,
            f: 12.0,
            last_ms: T0,
            impressions_ms: Vec::new(),
        };
        let mut rng = Rng::new(7);
        let mut strong_wins = 0;
        for _ in 0..40 {
            if thompson(&strong, &mut rng) > thompson(&weak, &mut rng) {
                strong_wins += 1;
            }
        }
        assert!(strong_wins >= 30, "{strong_wins}");
    }

    #[test]
    fn missing_json_fields_default() {
        let beta: AreaBeta = serde_json::from_str("{}").expect("beta");
        assert_eq!(beta.s, 0.0);
        assert_eq!(beta.f, 0.0);
        assert!(beta.impressions_ms.is_empty());
    }
}
