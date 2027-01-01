//! Dependency-free Phase-3 GRU shadow entry / graduation gate.
//!
//! No neural runtime is linked. This module only decides whether a future
//! `candle` GRU candidate may enter or leave shadow evaluation, using the
//! same calibration, OPE, safety, and canary invariants as the statistical
//! layer. All thresholds are internal engineering defaults.

use serde::{Deserialize, Serialize};

/// Settled OPE-eligible decisions required to enter shadow.
pub const ENTER_MIN_SETTLED: u32 = 2_000;
/// Distinct local days required to enter shadow.
pub const ENTER_MIN_DAYS: u32 = 28;
/// Rolling window size for Brier/ECE plateau checks.
pub const CALIB_WINDOW: u32 = 500;
/// Max absolute change in Brier/ECE across consecutive weekly windows.
pub const CALIB_DELTA_MAX: f64 = 0.005;
/// Consecutive weekly windows that must show a plateau.
pub const CALIB_WEEKS: u32 = 3;
/// Matched shadow decisions required to graduate.
pub const GRAD_MIN_MATCHED: u32 = 1_000;
/// p95 inference latency budget (ms) on CPU.
pub const GRAD_P95_MS: f64 = 1.0;
/// Model + state size budget (bytes).
pub const GRAD_SIZE_MAX: u64 = 1_048_576;

/// Reasons a gate condition failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateFail {
    SettledBelowFloor { have: u32, need: u32 },
    DaysBelowFloor { have: u32, need: u32 },
    BrierNotPlateau,
    EceNotPlateau,
    ResidualIntervalIncludesZero,
    DrLiftNotPositive,
    SnipsLiftNotPositive,
    EceWorseThanStatistical,
    LatencyOverBudget { p95_ms: f64 },
    SizeOverBudget { bytes: u64 },
    SafetyRegression { invariant: String },
    CanaryNotPassed,
    ForgottenOrDrifted,
    InsufficientData,
}

/// Inputs measured offline / at runtime for the enter check.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EnterEvidence {
    pub settled_ope_eligible: u32,
    pub distinct_local_days: u32,
    /// Absolute Brier deltas across 3 consecutive weekly windows (len 2).
    pub brier_week_deltas: [f64; 2],
    /// Absolute ECE deltas across 3 consecutive weekly windows (len 2).
    pub ece_week_deltas: [f64; 2],
    /// Lower 95% bootstrap bound of lag-2/3 log-loss improvement over lag-1.
    pub residual_lift_lo: f64,
    pub forgotten_or_drifted: bool,
}

/// Inputs for graduation from shadow.
#[derive(Debug, Clone, PartialEq)]
pub struct GraduateEvidence {
    pub matched_shadow: u32,
    pub dr_lift_lo: f64,
    pub snips_lift_lo: f64,
    pub gru_ece: f64,
    pub statistical_ece: f64,
    pub p95_inference_ms: f64,
    pub model_state_bytes: u64,
    pub safety_ok: bool,
    pub safety_failures: Vec<&'static str>,
    pub canary_passed: bool,
    pub forgotten_or_drifted: bool,
}

/// Decide whether a GRU may enter shadow evaluation.
pub fn may_enter_shadow(ev: &EnterEvidence) -> Result<(), Vec<GateFail>> {
    let mut fails = Vec::new();
    if ev.forgotten_or_drifted {
        fails.push(GateFail::ForgottenOrDrifted);
    }
    if ev.settled_ope_eligible < ENTER_MIN_SETTLED {
        fails.push(GateFail::SettledBelowFloor {
            have: ev.settled_ope_eligible,
            need: ENTER_MIN_SETTLED,
        });
    }
    if ev.distinct_local_days < ENTER_MIN_DAYS {
        fails.push(GateFail::DaysBelowFloor {
            have: ev.distinct_local_days,
            need: ENTER_MIN_DAYS,
        });
    }
    if ev
        .brier_week_deltas
        .iter()
        .any(|d| !d.is_finite() || *d >= CALIB_DELTA_MAX)
    {
        fails.push(GateFail::BrierNotPlateau);
    }
    if ev
        .ece_week_deltas
        .iter()
        .any(|d| !d.is_finite() || *d >= CALIB_DELTA_MAX)
    {
        fails.push(GateFail::EceNotPlateau);
    }
    if !ev.residual_lift_lo.is_finite() || ev.residual_lift_lo <= 0.0 {
        fails.push(GateFail::ResidualIntervalIncludesZero);
    }
    if fails.is_empty() {
        Ok(())
    } else {
        Err(fails)
    }
}

/// Decide whether a GRU may graduate from shadow into a later ramp.
pub fn may_graduate(ev: &GraduateEvidence) -> Result<(), Vec<GateFail>> {
    let mut fails = Vec::new();
    if ev.forgotten_or_drifted {
        fails.push(GateFail::ForgottenOrDrifted);
    }
    if ev.matched_shadow < GRAD_MIN_MATCHED {
        fails.push(GateFail::SettledBelowFloor {
            have: ev.matched_shadow,
            need: GRAD_MIN_MATCHED,
        });
    }
    if !ev.dr_lift_lo.is_finite() || ev.dr_lift_lo <= 0.0 {
        fails.push(GateFail::DrLiftNotPositive);
    }
    if !ev.snips_lift_lo.is_finite() || ev.snips_lift_lo <= 0.0 {
        fails.push(GateFail::SnipsLiftNotPositive);
    }
    if !ev.gru_ece.is_finite()
        || !ev.statistical_ece.is_finite()
        || ev.gru_ece > ev.statistical_ece
    {
        fails.push(GateFail::EceWorseThanStatistical);
    }
    if !ev.p95_inference_ms.is_finite() || ev.p95_inference_ms > GRAD_P95_MS {
        fails.push(GateFail::LatencyOverBudget {
            p95_ms: ev.p95_inference_ms,
        });
    }
    if ev.model_state_bytes > GRAD_SIZE_MAX {
        fails.push(GateFail::SizeOverBudget {
            bytes: ev.model_state_bytes,
        });
    }
    if !ev.safety_ok {
        for inv in &ev.safety_failures {
            fails.push(GateFail::SafetyRegression {
                invariant: (*inv).into(),
            });
        }
        if ev.safety_failures.is_empty() {
            fails.push(GateFail::SafetyRegression {
                invariant: "unspecified".into(),
            });
        }
    }
    if !ev.canary_passed {
        fails.push(GateFail::CanaryNotPassed);
    }
    if fails.is_empty() {
        Ok(())
    } else {
        Err(fails)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter_ok() -> EnterEvidence {
        EnterEvidence {
            settled_ope_eligible: ENTER_MIN_SETTLED,
            distinct_local_days: ENTER_MIN_DAYS,
            brier_week_deltas: [0.001, 0.002],
            ece_week_deltas: [0.001, 0.001],
            residual_lift_lo: 0.01,
            forgotten_or_drifted: false,
        }
    }

    fn grad_ok() -> GraduateEvidence {
        GraduateEvidence {
            matched_shadow: GRAD_MIN_MATCHED,
            dr_lift_lo: 0.02,
            snips_lift_lo: 0.01,
            gru_ece: 0.10,
            statistical_ece: 0.12,
            p95_inference_ms: 0.5,
            model_state_bytes: 25_344,
            safety_ok: true,
            safety_failures: Vec::new(),
            canary_passed: true,
            forgotten_or_drifted: false,
        }
    }

    #[test]
    fn enter_boundaries() {
        assert!(may_enter_shadow(&enter_ok()).is_ok());
        let mut below = enter_ok();
        below.settled_ope_eligible = ENTER_MIN_SETTLED - 1;
        assert!(may_enter_shadow(&below).is_err());
        let mut days = enter_ok();
        days.distinct_local_days = ENTER_MIN_DAYS - 1;
        assert!(may_enter_shadow(&days).is_err());
        let mut plateau = enter_ok();
        plateau.brier_week_deltas[1] = CALIB_DELTA_MAX;
        assert!(may_enter_shadow(&plateau).is_err());
        let mut residual = enter_ok();
        residual.residual_lift_lo = 0.0;
        assert!(may_enter_shadow(&residual).is_err());
        let mut drift = enter_ok();
        drift.forgotten_or_drifted = true;
        assert!(may_enter_shadow(&drift).is_err());
    }

    #[test]
    fn graduate_boundaries_and_safety() {
        assert!(may_graduate(&grad_ok()).is_ok());
        let mut n = grad_ok();
        n.matched_shadow = GRAD_MIN_MATCHED - 1;
        assert!(may_graduate(&n).is_err());
        let mut dr = grad_ok();
        dr.dr_lift_lo = 0.0;
        assert!(may_graduate(&dr).is_err());
        let mut sn = grad_ok();
        sn.snips_lift_lo = -0.01;
        assert!(may_graduate(&sn).is_err());
        let mut ece = grad_ok();
        ece.gru_ece = ece.statistical_ece + 0.01;
        assert!(may_graduate(&ece).is_err());
        let mut lat = grad_ok();
        lat.p95_inference_ms = GRAD_P95_MS + 0.1;
        assert!(may_graduate(&lat).is_err());
        let mut size = grad_ok();
        size.model_state_bytes = GRAD_SIZE_MAX + 1;
        assert!(may_graduate(&size).is_err());
        let mut safety = grad_ok();
        safety.safety_ok = false;
        safety.safety_failures = vec!["pins"];
        let err = may_graduate(&safety).unwrap_err();
        assert!(err.iter().any(|f| matches!(f, GateFail::SafetyRegression { .. })));
        let mut canary = grad_ok();
        canary.canary_passed = false;
        assert!(may_graduate(&canary).is_err());
    }

    #[test]
    fn any_single_failed_condition_blocks() {
        let mut e = enter_ok();
        e.ece_week_deltas[0] = CALIB_DELTA_MAX + 0.001;
        let fails = may_enter_shadow(&e).unwrap_err();
        assert_eq!(fails.len(), 1);
        assert_eq!(fails[0], GateFail::EceNotPlateau);
    }
}
