//! Offline policy evaluation for quick-chip logs.
//!
//! Reads persisted per-slot propensities (`ShownChip.p`) from
//! [`crate::chip_store`] and reports IPS, SNIPS, DR, ESS, retained fraction,
//! and bootstrap confidence intervals. Evaluation is slot-level against the
//! logged candidate set. Deterministic (`p >= 1`), holdout, censored, and
//! missing-propensity rows are excluded and counted.
//!
//! Pure estimators live here so routing OPE in `nyx-agent` can reuse them.

use serde::{Deserialize, Serialize};

use crate::chip_store::{ChipEvent, ChipOutcome};
use crate::chips::ChipMemory;

/// Propensity floor matching the routing bandit (`P_FLOOR = 0.01`).
pub const P_FLOOR: f64 = 0.01;
/// Default bootstrap resamples.
pub const BOOTSTRAP_DEFAULT: usize = 1_000;

/// One evaluated chip-slot observation.
#[derive(Debug, Clone, PartialEq)]
pub struct ChipOpeRow {
    pub reward: f64,
    /// Logging propensity for the taken slot action.
    pub propensity: f64,
    /// Evaluated policy probability for the same slot action.
    pub pi: f64,
    /// Simple local reward estimate for DR.
    pub reward_hat: f64,
}

/// Exclusion counters for chip-log filtering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChipOpeExclusions {
    pub deterministic: u32,
    pub holdout: u32,
    pub censored: u32,
    pub missing_propensity: u32,
}

/// Typed OPE result; never NaN/Infinity as a successful score.
#[derive(Debug, Clone, PartialEq)]
pub enum OpeScore {
    Ok(OpeEstimates),
    InsufficientData { reason: &'static str },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpeEstimates {
    pub n: u32,
    pub ips: f64,
    pub snips: f64,
    pub dr: f64,
    pub ess: f64,
    pub retained_frac: f64,
    pub clipped: u32,
    pub ips_ci: (f64, f64),
    pub snips_ci: (f64, f64),
    pub dr_ci: (f64, f64),
}

/// SplitMix64 for injectable, repeatable bootstrap seeds.
#[derive(Debug, Clone)]
pub struct BootstrapRng(u64);

impl BootstrapRng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() as usize) % n
    }
}

/// Importance weight `π / max(p, p_floor)` with clipping count.
pub fn importance_weight(pi: f64, p: f64) -> (f64, bool) {
    if !pi.is_finite() || pi < 0.0 || !p.is_finite() {
        return (0.0, false);
    }
    let denom = p.max(P_FLOOR);
    let clipped = p < P_FLOOR && p > 0.0;
    (pi / denom, clipped)
}

/// SNIPS = Σ w r / Σ w.
pub fn snips(weights: &[f64], rewards: &[f64]) -> Option<f64> {
    if weights.len() != rewards.len() || weights.is_empty() {
        return None;
    }
    let mut sw = 0.0;
    let mut swr = 0.0;
    for (w, r) in weights.iter().zip(rewards.iter()) {
        if !w.is_finite() || !r.is_finite() || *w <= 0.0 {
            continue;
        }
        sw += *w;
        swr += *w * *r;
    }
    if sw <= 0.0 || !sw.is_finite() || !swr.is_finite() {
        None
    } else {
        Some(swr / sw)
    }
}

/// ESS = (Σ w)² / Σ w².
pub fn ess(weights: &[f64]) -> Option<f64> {
    let mut sw = 0.0;
    let mut sw2 = 0.0;
    for w in weights {
        if !w.is_finite() || *w <= 0.0 {
            continue;
        }
        sw += *w;
        sw2 += *w * *w;
    }
    if sw2 <= 0.0 || !sw.is_finite() || !sw2.is_finite() {
        None
    } else {
        Some((sw * sw) / sw2)
    }
}

/// IPS mean: Σ (w r) / n over all rows (zero weight when unmatched).
pub fn ips_mean(weights: &[f64], rewards: &[f64]) -> Option<f64> {
    if weights.len() != rewards.len() || weights.is_empty() {
        return None;
    }
    let n = weights.len() as f64;
    let mut s = 0.0;
    for (w, r) in weights.iter().zip(rewards.iter()) {
        if w.is_finite() && r.is_finite() {
            s += *w * *r;
        }
    }
    let out = s / n;
    out.is_finite().then_some(out)
}

/// Doubly robust mean using a per-row reward estimate.
pub fn dr_mean(rows: &[ChipOpeRow]) -> Option<f64> {
    if rows.is_empty() {
        return None;
    }
    let n = rows.len() as f64;
    let mut s = 0.0;
    for row in rows {
        let (w, _) = importance_weight(row.pi, row.propensity);
        let term = row.reward_hat + w * (row.reward - row.reward_hat);
        if term.is_finite() {
            s += term;
        }
    }
    let out = s / n;
    out.is_finite().then_some(out)
}

/// Percentile CI from a sample (inclusive indexes).
pub fn percentile_ci(samples: &mut [f64], lo: f64, hi: f64) -> Option<(f64, f64)> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = samples.len();
    let idx = |p: f64| ((p * (n.saturating_sub(1) as f64)).round() as usize).min(n - 1);
    let a = samples[idx(lo)];
    let b = samples[idx(hi)];
    (a.is_finite() && b.is_finite()).then_some((a, b))
}

/// Evaluate OPE over prepared rows with a fixed bootstrap seed.
pub fn evaluate(rows: &[ChipOpeRow], bootstrap: usize, seed: u64) -> OpeScore {
    if rows.is_empty() {
        return OpeScore::InsufficientData {
            reason: "empty_input",
        };
    }
    let mut weights = Vec::with_capacity(rows.len());
    let mut rewards = Vec::with_capacity(rows.len());
    let mut clipped = 0u32;
    for row in rows {
        let (w, was_clipped) = importance_weight(row.pi, row.propensity);
        if was_clipped {
            clipped += 1;
        }
        weights.push(w);
        rewards.push(row.reward);
    }
    let Some(ips) = ips_mean(&weights, &rewards) else {
        return OpeScore::InsufficientData {
            reason: "non_finite_ips",
        };
    };
    let Some(snips_v) = snips(&weights, &rewards) else {
        return OpeScore::InsufficientData {
            reason: "zero_total_weight",
        };
    };
    let Some(dr) = dr_mean(rows) else {
        return OpeScore::InsufficientData {
            reason: "non_finite_dr",
        };
    };
    let Some(ess_v) = ess(&weights) else {
        return OpeScore::InsufficientData {
            reason: "zero_ess",
        };
    };
    let retained = weights.iter().filter(|w| **w > 0.0).count() as f64 / rows.len() as f64;

    let draws = bootstrap.max(1);
    let mut rng = BootstrapRng::new(seed);
    let mut ips_s = Vec::with_capacity(draws);
    let mut snips_s = Vec::with_capacity(draws);
    let mut dr_s = Vec::with_capacity(draws);
    for _ in 0..draws {
        let mut sample = Vec::with_capacity(rows.len());
        for _ in 0..rows.len() {
            sample.push(rows[rng.below(rows.len())].clone());
        }
        let mut w = Vec::with_capacity(sample.len());
        let mut r = Vec::with_capacity(sample.len());
        for row in &sample {
            let (ww, _) = importance_weight(row.pi, row.propensity);
            w.push(ww);
            r.push(row.reward);
        }
        if let Some(v) = ips_mean(&w, &r) {
            ips_s.push(v);
        }
        if let Some(v) = snips(&w, &r) {
            snips_s.push(v);
        }
        if let Some(v) = dr_mean(&sample) {
            dr_s.push(v);
        }
    }
    let ips_ci = percentile_ci(&mut ips_s, 0.025, 0.975).unwrap_or((ips, ips));
    let snips_ci = percentile_ci(&mut snips_s, 0.025, 0.975).unwrap_or((snips_v, snips_v));
    let dr_ci = percentile_ci(&mut dr_s, 0.025, 0.975).unwrap_or((dr, dr));

    OpeScore::Ok(OpeEstimates {
        n: rows.len() as u32,
        ips,
        snips: snips_v,
        dr,
        ess: ess_v,
        retained_frac: retained,
        clipped,
        ips_ci,
        snips_ci,
        dr_ci,
    })
}

/// Build OPE rows from chip memory, evaluating policy `pi_for_slot`.
///
/// `pi_for_slot(event, slot_index, chip_key) -> Option<f64>` returns the
/// evaluated policy's probability for that slot's taken chip.
pub fn rows_from_chip_memory(
    mem: &ChipMemory,
    mut pi_for_slot: impl FnMut(&ChipEvent, usize, &str) -> Option<f64>,
) -> (Vec<ChipOpeRow>, ChipOpeExclusions) {
    let mut rows = Vec::new();
    let mut excl = ChipOpeExclusions::default();
    for ev in &mem.events {
        if ev.holdout {
            excl.holdout = excl.holdout.saturating_add(1);
            continue;
        }
        let Some(outcome) = &ev.outcome else {
            excl.censored = excl.censored.saturating_add(1);
            continue;
        };
        let (taken_key, taken_slot, reward) = match outcome {
            ChipOutcome::Picked { key, slot, .. } => (key.as_str(), *slot as usize, 1.0),
            ChipOutcome::Dismissed { key, slot, .. } => (key.as_str(), *slot as usize, 0.0),
        };
        let Some(shown) = ev.shown.get(taken_slot).filter(|s| s.key == taken_key) else {
            // Fall back to key search if slot drifted.
            let Some((i, shown)) = ev
                .shown
                .iter()
                .enumerate()
                .find(|(_, s)| s.key == taken_key)
            else {
                excl.missing_propensity = excl.missing_propensity.saturating_add(1);
                continue;
            };
            push_row(
                &mut rows,
                &mut excl,
                ev,
                i,
                shown,
                reward,
                &mut pi_for_slot,
            );
            continue;
        };
        push_row(
            &mut rows,
            &mut excl,
            ev,
            taken_slot,
            shown,
            reward,
            &mut pi_for_slot,
        );
    }
    (rows, excl)
}

fn push_row(
    rows: &mut Vec<ChipOpeRow>,
    excl: &mut ChipOpeExclusions,
    ev: &ChipEvent,
    slot: usize,
    shown: &crate::chip_store::ShownChip,
    reward: f64,
    pi_for_slot: &mut impl FnMut(&ChipEvent, usize, &str) -> Option<f64>,
) {
    let p = f64::from(shown.p);
    if !p.is_finite() || p <= 0.0 {
        excl.missing_propensity = excl.missing_propensity.saturating_add(1);
        return;
    }
    if p >= 1.0 {
        excl.deterministic = excl.deterministic.saturating_add(1);
        return;
    }
    let Some(pi) = pi_for_slot(ev, slot, &shown.key) else {
        return;
    };
    rows.push(ChipOpeRow {
        reward,
        propensity: p,
        pi,
        reward_hat: reward,
    });
}

/// Score chip memory under a candidate that mirrors logged `p` (identity).
pub fn score_logged_policy(mem: &ChipMemory, seed: u64) -> (OpeScore, ChipOpeExclusions) {
    let (rows, excl) = rows_from_chip_memory(mem, |ev, i, _| {
        ev.shown
            .get(i)
            .map(|s| f64::from(s.p))
            .filter(|p| p.is_finite() && *p > 0.0 && *p < 1.0)
    });
    (evaluate(&rows, BOOTSTRAP_DEFAULT, seed), excl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip_store::{ChipClient, ChipEvent, ChipOutcome, ShownChip};
    use crate::chips::ChipMemory;

    #[test]
    fn hand_calculated_snips_and_ess() {
        let w = [2.0, 1.0, 1.0];
        let r = [1.0, 0.0, 1.0];
        assert!((snips(&w, &r).unwrap() - 0.75).abs() < 1e-12);
        assert!((ess(&w).unwrap() - (16.0 / 6.0)).abs() < 1e-12);
    }

    #[test]
    fn identical_policies_and_clipped_weights() {
        let rows = vec![
            ChipOpeRow {
                reward: 1.0,
                propensity: 0.5,
                pi: 0.5,
                reward_hat: 0.5,
            },
            ChipOpeRow {
                reward: 0.0,
                propensity: 0.001,
                pi: 0.5,
                reward_hat: 0.5,
            },
        ];
        let score = evaluate(&rows, 50, 7);
        let OpeScore::Ok(est) = score else {
            panic!("expected ok");
        };
        assert_eq!(est.n, 2);
        assert_eq!(est.clipped, 1);
        assert!(est.ips.is_finite() && est.snips.is_finite() && est.dr.is_finite());
        assert!(est.ess > 0.0);
    }

    #[test]
    fn empty_and_zero_weight_are_insufficient() {
        assert!(matches!(
            evaluate(&[], 10, 1),
            OpeScore::InsufficientData { .. }
        ));
        let rows = [ChipOpeRow {
            reward: 1.0,
            propensity: 0.5,
            pi: 0.0,
            reward_hat: 0.5,
        }];
        assert!(matches!(
            evaluate(&rows, 10, 1),
            OpeScore::InsufficientData {
                reason: "zero_total_weight"
            }
        ));
    }

    #[test]
    fn seeded_bootstrap_is_repeatable() {
        let rows = vec![
            ChipOpeRow {
                reward: 1.0,
                propensity: 0.4,
                pi: 0.4,
                reward_hat: 0.5,
            },
            ChipOpeRow {
                reward: 0.0,
                propensity: 0.6,
                pi: 0.6,
                reward_hat: 0.5,
            },
            ChipOpeRow {
                reward: 1.0,
                propensity: 0.3,
                pi: 0.3,
                reward_hat: 0.5,
            },
        ];
        let a = evaluate(&rows, 100, 42);
        let b = evaluate(&rows, 100, 42);
        assert_eq!(a, b);
        let c = evaluate(&rows, 100, 43);
        assert_ne!(a, c);
    }

    fn sample_event(p: f32, holdout: bool, outcome: Option<ChipOutcome>) -> ChipEvent {
        ChipEvent {
            at: 1_000,
            surface: "chat".into(),
            client: ChipClient::default(),
            shown: vec![
                ShownChip {
                    key: "a".into(),
                    source: "learn".into(),
                    slot: 0,
                    p,
                    x: Vec::new(),
                },
                ShownChip {
                    key: "b".into(),
                    source: "learn".into(),
                    slot: 1,
                    p: 1.0 - p,
                    x: Vec::new(),
                },
            ],
            outcome,
            holdout,
            next_at: None,
            set_aside: false,
            ..ChipEvent::default()
        }
    }

    #[test]
    fn chip_store_fixture_reads_p_and_excludes_bad_rows() {
        let mut mem = ChipMemory::default();
        mem.events.push(sample_event(
            0.4,
            false,
            Some(ChipOutcome::Picked {
                key: "a".into(),
                slot: 0,
                at: 2_000,
            }),
        ));
        mem.events.push(sample_event(
            1.0,
            false,
            Some(ChipOutcome::Picked {
                key: "a".into(),
                slot: 0,
                at: 2_000,
            }),
        ));
        mem.events.push(sample_event(
            0.4,
            true,
            Some(ChipOutcome::Picked {
                key: "a".into(),
                slot: 0,
                at: 2_000,
            }),
        ));
        mem.events.push(sample_event(0.4, false, None));

        let (score, excl) = score_logged_policy(&mem, 9);
        assert_eq!(excl.deterministic, 1);
        assert_eq!(excl.holdout, 1);
        assert_eq!(excl.censored, 1);
        let OpeScore::Ok(ref est) = score else {
            panic!("expected ok from valid row");
        };
        assert_eq!(est.n, 1);

        // Changing stored propensity changes IPS when the candidate π is fixed.
        let (rows_hi, _) = rows_from_chip_memory(&mem, |_, _, _| Some(0.5));
        mem.events[0].shown[0].p = 0.1;
        let (rows_lo, _) = rows_from_chip_memory(&mem, |_, _, _| Some(0.5));
        let a = evaluate(&rows_hi, 9, 1);
        let b = evaluate(&rows_lo, 9, 1);
        assert_ne!(a, b);
    }
}
