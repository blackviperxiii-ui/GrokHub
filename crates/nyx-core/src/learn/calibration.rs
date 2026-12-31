//! Shadow evaluation, Brier/ECE calibration, smooth ramp blending, and
//! automatic drift fallback back to deterministic rules.
//!
//! All floors, window sizes, bin counts, and drift margins are documented
//! engineering defaults (untested against real per-user volumes). Evaluation
//! runs strictly in-memory / background; hot decision paths read only the
//! cached [`BlendState`] and fall back to rules on any error or invalid score.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use super::invariants::LearnerPhase;

/// Per-context belief floor (decayed observations).
pub const FLOOR_BELIEF: f64 = 10.0;
/// Routing / bandit floor (settled outcomes per context; matches `route/bandit.rs`).
pub const FLOOR_ROUTING_BANDIT: u32 = 20;
/// Chip ranking floor (matches `GATE_MIN_SHOWS = 50` in `chip_rank.rs`).
pub const FLOOR_CHIPS: u32 = 50;
/// Markov transition floor (outgoing decayed transition weight from previous key).
pub const FLOOR_TRANSITIONS: f64 = 5.0;

/// Rolling window of the newest time-ordered settled predictions.
pub const EVAL_WINDOW: usize = 200;
/// Equal-width probability bins for Expected Calibration Error (ECE).
pub const ECE_BINS: usize = 10;

/// Default drift tolerance: fall back when model Brier exceeds baseline Brier
/// by more than this margin (engineering default, untested).
pub const DRIFT_BRIER_MARGIN: f64 = 0.05;
/// Default drift tolerance: fall back when model ECE exceeds baseline ECE
/// by more than this margin (engineering default, untested).
pub const DRIFT_ECE_MARGIN: f64 = 0.10;

/// One time-ordered, held-out prediction paired with its settled outcome.
///
/// Always record predictions *before* updating the learner with the outcome so
/// calibration never leaks future information.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SettledPrediction {
    pub at_ms: u64,
    pub model_p: f64,
    pub baseline_p: f64,
    pub actual: bool,
}

impl SettledPrediction {
    fn valid(self) -> bool {
        self.model_p.is_finite()
            && (0.0..=1.0).contains(&self.model_p)
            && self.baseline_p.is_finite()
            && (0.0..=1.0).contains(&self.baseline_p)
    }
}

/// Summary of a calibration check over a rolling window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CalibrationReport {
    pub n: usize,
    pub model_brier: Option<f64>,
    pub baseline_brier: Option<f64>,
    pub model_ece: Option<f64>,
    pub baseline_ece: Option<f64>,
    pub drifted: bool,
    pub invalid: bool,
}

/// Exact Brier score `mean((p - y)^2)`.
///
/// Returns `None` on empty input or if any prediction probability is non-finite
/// or outside `[0.0, 1.0]`.
pub fn brier_score(preds: &[SettledPrediction]) -> Option<f64> {
    if preds.is_empty() {
        return None;
    }
    let mut sum = 0.0;
    for p in preds {
        if !p.model_p.is_finite() || !(0.0..=1.0).contains(&p.model_p) {
            return None;
        }
        let y = if p.actual { 1.0 } else { 0.0 };
        let d = p.model_p - y;
        sum += d * d;
    }
    Some(sum / preds.len() as f64)
}

fn brier_baseline(preds: &[SettledPrediction]) -> Option<f64> {
    if preds.is_empty() {
        return None;
    }
    let mut sum = 0.0;
    for p in preds {
        if !p.baseline_p.is_finite() || !(0.0..=1.0).contains(&p.baseline_p) {
            return None;
        }
        let y = if p.actual { 1.0 } else { 0.0 };
        let d = p.baseline_p - y;
        sum += d * d;
    }
    Some(sum / preds.len() as f64)
}

/// Exact Expected Calibration Error (ECE) over `bins` equal-width bins in
/// `[0.0, 1.0]`: `sum_b (n_b / N) * |accuracy_b - confidence_b|`.
///
/// Returns `None` on empty input, `bins == 0`, or any invalid probability.
pub fn ece_score(preds: &[SettledPrediction], bins: usize) -> Option<f64> {
    if preds.is_empty() || bins == 0 {
        return None;
    }
    let mut counts = vec![0usize; bins];
    let mut conf_sum = vec![0.0f64; bins];
    let mut acc_sum = vec![0.0f64; bins];
    for p in preds {
        if !p.model_p.is_finite() || !(0.0..=1.0).contains(&p.model_p) {
            return None;
        }
        let idx = ((p.model_p * bins as f64).floor() as usize).min(bins - 1);
        counts[idx] += 1;
        conf_sum[idx] += p.model_p;
        if p.actual {
            acc_sum[idx] += 1.0;
        }
    }
    let n = preds.len() as f64;
    let mut ece = 0.0;
    for b in 0..bins {
        if counts[b] > 0 {
            let nb = counts[b] as f64;
            let acc = acc_sum[b] / nb;
            let conf = conf_sum[b] / nb;
            ece += (nb / n) * (acc - conf).abs();
        }
    }
    Some(ece)
}

fn ece_baseline(preds: &[SettledPrediction], bins: usize) -> Option<f64> {
    if preds.is_empty() || bins == 0 {
        return None;
    }
    let mut counts = vec![0usize; bins];
    let mut conf_sum = vec![0.0f64; bins];
    let mut acc_sum = vec![0.0f64; bins];
    for p in preds {
        if !p.baseline_p.is_finite() || !(0.0..=1.0).contains(&p.baseline_p) {
            return None;
        }
        let idx = ((p.baseline_p * bins as f64).floor() as usize).min(bins - 1);
        counts[idx] += 1;
        conf_sum[idx] += p.baseline_p;
        if p.actual {
            acc_sum[idx] += 1.0;
        }
    }
    let n = preds.len() as f64;
    let mut ece = 0.0;
    for b in 0..bins {
        if counts[b] > 0 {
            let nb = counts[b] as f64;
            ece += (nb / n) * ((acc_sum[b] / nb) - (conf_sum[b] / nb)).abs();
        }
    }
    Some(ece)
}

/// Evaluate up to the last [`EVAL_WINDOW`] settled predictions against the
/// deterministic baseline.
pub fn evaluate_window(preds: &[SettledPrediction]) -> CalibrationReport {
    let start = preds.len().saturating_sub(EVAL_WINDOW);
    let slice = &preds[start..];
    if slice.is_empty() {
        return CalibrationReport {
            n: 0,
            model_brier: None,
            baseline_brier: None,
            model_ece: None,
            baseline_ece: None,
            drifted: false,
            invalid: false,
        };
    }
    if slice.iter().any(|p| !p.valid()) {
        return CalibrationReport {
            n: slice.len(),
            model_brier: None,
            baseline_brier: None,
            model_ece: None,
            baseline_ece: None,
            drifted: true,
            invalid: true,
        };
    }
    let mb = brier_score(slice);
    let bb = brier_baseline(slice);
    let me = ece_score(slice, ECE_BINS);
    let be = ece_baseline(slice, ECE_BINS);
    let drifted = match (mb, bb, me, be) {
        (Some(mb), Some(bb), Some(me), Some(be)) => {
            mb > bb + DRIFT_BRIER_MARGIN || me > be + DRIFT_ECE_MARGIN
        }
        _ => true,
    };
    CalibrationReport {
        n: slice.len(),
        model_brier: mb,
        baseline_brier: bb,
        model_ece: me,
        baseline_ece: be,
        drifted,
        invalid: false,
    }
}

/// Ramp weight: `clamp((n - floor) / ramp, 0, 1)`. When `ramp <= 0`, returns
/// `1.0` once `n >= floor` and `0.0` below.
pub fn ramp_weight(n: f64, floor: f64, ramp: f64) -> f64 {
    if !n.is_finite() || !floor.is_finite() || !ramp.is_finite() {
        return 0.0;
    }
    if n < floor {
        return 0.0;
    }
    if ramp <= 0.0 {
        return 1.0;
    }
    ((n - floor) / ramp).clamp(0.0, 1.0)
}

/// Blend rule score and learned score: `(1 - w) * rule + w * learned`.
///
/// Any non-finite input or `weight <= 0` returns `rule_score` unchanged.
pub fn blend_score(rule_score: f64, learned_score: f64, weight: f64) -> f64 {
    if !rule_score.is_finite() {
        return rule_score;
    }
    if !learned_score.is_finite() || !weight.is_finite() || weight <= 0.0 {
        return rule_score;
    }
    let w = weight.clamp(0.0, 1.0);
    (1.0 - w) * rule_score + w * learned_score
}

/// Per-learner, per-context blend state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BlendState {
    ColdStart,
    Shadow,
    Ramp {
        weight: f64,
    },
    Active,
    Fallback {
        reset_at_ms: u64,
        fresh_settled: u32,
    },
}

impl BlendState {
    pub fn phase(self) -> LearnerPhase {
        match self {
            Self::ColdStart => LearnerPhase::ColdStart,
            Self::Shadow => LearnerPhase::Shadow,
            Self::Ramp { .. } => LearnerPhase::Ramp,
            Self::Active => LearnerPhase::Active,
            Self::Fallback { .. } => LearnerPhase::Fallback,
        }
    }

    pub fn weight(self) -> f64 {
        match self {
            Self::ColdStart | Self::Shadow | Self::Fallback { .. } => 0.0,
            Self::Ramp { weight } => {
                if weight.is_finite() {
                    weight.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            Self::Active => 1.0,
        }
    }
}

/// Rolling evaluator for one `(learner, context)` pair.
#[derive(Debug, Clone)]
pub struct LearnerCalibration {
    floor: f64,
    ramp: f64,
    window: VecDeque<SettledPrediction>,
    state: BlendState,
    last_reset_ms: u64,
}

impl LearnerCalibration {
    pub fn new(floor: f64) -> Self {
        let f = if floor.is_finite() && floor > 0.0 {
            floor
        } else {
            FLOOR_BELIEF
        };
        Self {
            floor: f,
            ramp: f,
            window: VecDeque::with_capacity(EVAL_WINDOW),
            state: BlendState::ColdStart,
            last_reset_ms: 0,
        }
    }

    pub fn state(&self) -> BlendState {
        self.state
    }

    pub fn report(&self) -> CalibrationReport {
        let slice: Vec<SettledPrediction> = self.window.iter().copied().collect();
        evaluate_window(&slice)
    }

    /// Force an immediate fallback to rules (e.g., watchdog pause or store error).
    pub fn trigger_fallback(&mut self, now_ms: u64) {
        self.window.clear();
        self.last_reset_ms = self.last_reset_ms.max(now_ms);
        self.state = BlendState::Fallback {
            reset_at_ms: self.last_reset_ms,
            fresh_settled: 0,
        };
    }

    /// Score a held-out prediction *before* the caller updates its learner from
    /// the same outcome, then refresh [`Self::state`].
    pub fn observe_and_update(
        &mut self,
        pred: SettledPrediction,
        decayed_n: f64,
        watchdog_paused: bool,
        now_ms: u64,
    ) -> BlendState {
        // Invalid prediction forces immediate fallback and window reset.
        if !pred.valid() || !decayed_n.is_finite() || watchdog_paused {
            self.trigger_fallback(now_ms);
            return self.state;
        }

        // Ignore stale pre-reset settlements so fallback cannot flap immediately.
        if let BlendState::Fallback { reset_at_ms, .. } = self.state {
            if pred.at_ms <= reset_at_ms {
                return self.state;
            }
        }

        if self.window.len() >= EVAL_WINDOW {
            self.window.pop_front();
        }
        self.window.push_back(pred);

        let report = self.report();
        if report.invalid {
            self.trigger_fallback(now_ms);
            return self.state;
        }

        // If we are in fallback, require a fresh set of settled outcomes >= floor
        // strictly after reset_at_ms AND passing calibration before re-promoting.
        if let BlendState::Fallback {
            reset_at_ms,
            fresh_settled,
        } = self.state
        {
            let fresh = fresh_settled.saturating_add(1);
            if f64::from(fresh) < self.floor || report.drifted || decayed_n < self.floor {
                self.state = BlendState::Fallback {
                    reset_at_ms,
                    fresh_settled: fresh,
                };
                return self.state;
            }
            let w = ramp_weight(f64::from(fresh), self.floor, self.ramp);
            self.state = if w >= 1.0 {
                BlendState::Active
            } else {
                BlendState::Ramp { weight: w }
            };
            return self.state;
        }

        // Below floor: cold start / shadow (or fall back if previously ramped/active).
        if decayed_n < self.floor {
            self.state = match self.state {
                BlendState::Ramp { .. } | BlendState::Active => {
                    self.trigger_fallback(now_ms);
                    self.state
                }
                _ => BlendState::Shadow,
            };
            return self.state;
        }

        // Floor reached: check drift once the eval window reaches the floor.
        if report.n as f64 >= self.floor && report.drifted {
            self.trigger_fallback(now_ms);
            return self.state;
        }

        if report.n as f64 >= self.floor {
            let w = ramp_weight(decayed_n, self.floor, self.ramp);
            self.state = if w >= 1.0 {
                BlendState::Active
            } else {
                BlendState::Ramp { weight: w }
            };
        } else {
            self.state = BlendState::Shadow;
        }
        self.state
    }
}

/// Thread-safe in-memory cache of [`BlendState`] read by decision hot paths.
static BLEND_CACHE: OnceLock<RwLock<BTreeMap<(String, String), BlendState>>> = OnceLock::new();

fn cache() -> &'static RwLock<BTreeMap<(String, String), BlendState>> {
    BLEND_CACHE.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Read the cached blend state for `(learner, context)`. Defaults to
/// [`BlendState::ColdStart`] (rules decide).
pub fn cached_state(learner: &str, context: &str) -> BlendState {
    cache()
        .read()
        .ok()
        .and_then(|m| m.get(&(learner.to_string(), context.to_string())).copied())
        .unwrap_or(BlendState::ColdStart)
}

/// Update the cached blend state for `(learner, context)`.
pub fn set_cached_state(learner: &str, context: &str, state: BlendState) {
    if let Ok(mut m) = cache().write() {
        m.insert((learner.to_string(), context.to_string()), state);
    }
}

/// Clear all cached blend states (called by unified Forget).
pub fn clear_cache() {
    if let Ok(mut m) = cache().write() {
        m.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_brier_and_ece_on_known_fixtures() {
        let preds = vec![
            SettledPrediction {
                at_ms: 1,
                model_p: 0.8,
                baseline_p: 0.5,
                actual: true,
            },
            SettledPrediction {
                at_ms: 2,
                model_p: 0.2,
                baseline_p: 0.5,
                actual: false,
            },
            SettledPrediction {
                at_ms: 3,
                model_p: 0.9,
                baseline_p: 0.5,
                actual: true,
            },
            SettledPrediction {
                at_ms: 4,
                model_p: 0.1,
                baseline_p: 0.5,
                actual: false,
            },
        ];
        // Brier = (0.04 + 0.04 + 0.01 + 0.01) / 4 = 0.025
        let brier = brier_score(&preds).unwrap();
        assert!((brier - 0.025).abs() < 1e-12, "brier={brier}");

        // 10 bins: [0.1, 0.2] -> bins 1 and 2 have acc 0.0; [0.8, 0.9] -> bins 8 and 9 have acc 1.0
        // Weighted |acc - conf| = (0.1 + 0.2 + 0.2 + 0.1) / 4 = 0.15
        let ece = ece_score(&preds, 10).unwrap();
        assert!((ece - 0.15).abs() < 1e-12, "ece={ece}");

        // Empty and invalid cases.
        assert_eq!(brier_score(&[]), None);
        assert_eq!(ece_score(&[], 10), None);
        assert_eq!(ece_score(&preds, 0), None);

        let mut bad = preds.clone();
        bad[0].model_p = f64::NAN;
        assert_eq!(brier_score(&bad), None);
        assert_eq!(ece_score(&bad, 10), None);
        assert!(evaluate_window(&bad).invalid);

        let mut oor = preds;
        oor[0].model_p = 1.2;
        assert_eq!(brier_score(&oor), None);
        assert!(evaluate_window(&oor).drifted);
    }

    #[test]
    fn ramp_drift_fallback_and_anti_flap() {
        let mut cal = LearnerCalibration::new(10.0);
        assert_eq!(cal.state(), BlendState::ColdStart);
        assert_eq!(cal.state().weight(), 0.0);

        // Ramp weight math: 0 -> 0.5 -> 1.0.
        assert!((ramp_weight(10.0, 10.0, 10.0) - 0.0).abs() < 1e-12);
        assert!((ramp_weight(15.0, 10.0, 10.0) - 0.5).abs() < 1e-12);
        assert!((ramp_weight(20.0, 10.0, 10.0) - 1.0).abs() < 1e-12);
        assert_eq!(blend_score(0.4, f64::NAN, 1.0), 0.4);
        assert!((blend_score(0.2, 0.8, 0.5) - 0.5).abs() < 1e-12);

        // Good predictions reach Ramp then Active.
        for i in 1..=10u64 {
            let p = SettledPrediction {
                at_ms: i * 1_000,
                model_p: if i % 2 == 0 { 0.9 } else { 0.1 },
                baseline_p: 0.5,
                actual: i % 2 == 0,
            };
            cal.observe_and_update(p, i as f64, false, i * 1_000);
        }
        assert_eq!(cal.state(), BlendState::Ramp { weight: 0.0 });
        let st_mid = cal.observe_and_update(
            SettledPrediction {
                at_ms: 15_000,
                model_p: 0.9,
                baseline_p: 0.5,
                actual: true,
            },
            15.0,
            false,
            15_000,
        );
        assert!((st_mid.weight() - 0.5).abs() < 1e-12);
        let st_active = cal.observe_and_update(
            SettledPrediction {
                at_ms: 20_000,
                model_p: 0.9,
                baseline_p: 0.5,
                actual: true,
            },
            20.0,
            false,
            20_000,
        );
        assert_eq!(st_active, BlendState::Active);

        // Inject drift (terrible predictions) -> immediate Fallback (w = 0).
        let mut t = 21_000u64;
        for _ in 0..10 {
            let p = SettledPrediction {
                at_ms: t,
                model_p: 0.99,
                baseline_p: 0.5,
                actual: false,
            };
            cal.observe_and_update(p, 25.0, false, t);
            t += 1_000;
            if matches!(cal.state(), BlendState::Fallback { .. }) {
                break;
            }
        }
        assert!(matches!(cal.state(), BlendState::Fallback { .. }));
        assert_eq!(cal.state().weight(), 0.0);

        // Fewer than floor fresh outcomes must NOT re-promote (anti-flapping).
        for _ in 0..9 {
            let p = SettledPrediction {
                at_ms: t,
                model_p: 0.95,
                baseline_p: 0.5,
                actual: true,
            };
            cal.observe_and_update(p, 30.0, false, t);
            t += 1_000;
            assert!(matches!(cal.state(), BlendState::Fallback { .. }));
        }
        // 10th fresh good prediction re-enters Ramp (not skipping straight past floor).
        let p = SettledPrediction {
            at_ms: t,
            model_p: 0.95,
            baseline_p: 0.5,
            actual: true,
        };
        let recovered = cal.observe_and_update(p, 30.0, false, t);
        assert!(matches!(recovered, BlendState::Ramp { .. }));
    }

    #[test]
    fn nan_and_watchdog_force_fallback() {
        let mut cal = LearnerCalibration::new(5.0);
        let nan_p = SettledPrediction {
            at_ms: 1_000,
            model_p: f64::NAN,
            baseline_p: 0.5,
            actual: true,
        };
        assert!(matches!(
            cal.observe_and_update(nan_p, 10.0, false, 1_000),
            BlendState::Fallback { .. }
        ));
        let ok = SettledPrediction {
            at_ms: 2_000,
            model_p: 0.9,
            baseline_p: 0.5,
            actual: true,
        };
        assert!(matches!(
            cal.observe_and_update(ok, 10.0, true, 2_000),
            BlendState::Fallback { .. }
        ));
    }
}
