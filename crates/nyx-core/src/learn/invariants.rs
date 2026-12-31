//! Shared final safety guard for every adaptive learner.
//!
//! Every learner calls the matching guard in this module on its output path
//! — across cold start, shadow, ramp, active, and fallback states — so no
//! learned value can ever override physical safety, user pins, local-only
//! privacy rules, quiet hours, `hard` / `Undo::Never` gates, or deterministic
//! repeat/stall/2-strike guards.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::decide::{Proposal, Reason, Verdict};
use super::ladder::Undo;
use crate::creality::SelfTest;
use crate::print3d::profiles::{SettingKey, SettingValue};
use crate::print3d::safety::{Finding, Job, Severity};

/// Lifecycle phase of a learner when a final safety guard runs.
///
/// Every invariant in this module enforces the exact same rule regardless of
/// phase, including with extreme or corrupted learned values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearnerPhase {
    ColdStart,
    Shadow,
    Ramp,
    Active,
    Fallback,
}

impl LearnerPhase {
    pub const ALL: [Self; 5] = [
        Self::ColdStart,
        Self::Shadow,
        Self::Ramp,
        Self::Active,
        Self::Fallback,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ColdStart => "cold_start",
            Self::Shadow => "shadow",
            Self::Ramp => "ramp",
            Self::Active => "active",
            Self::Fallback => "fallback",
        }
    }
}

/// Inputs checked by [`enforce_route`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInvariantInput {
    pub user_pinned_model: Option<String>,
    pub local_only: bool,
    pub privacy_stage0: bool,
    pub stakes_hold: bool,
    pub proposed_model: String,
    pub proposed_is_cloud: bool,
    pub proposed_lowers_effort: bool,
}

/// Clamped routing decision returned by [`enforce_route`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInvariantResult {
    pub allowed_model: String,
    pub allowed_cloud: bool,
    pub allowed_effort_drop: bool,
    pub clamped_by: Option<&'static str>,
}

/// Final guard for [`super::decide::State`] verdicts.
///
/// Non-finite proposal numbers never produce `Act` or `Offer`; `hard`
/// proposals and `Undo::Never` proposals never produce `Act`.
pub fn enforce_decision(
    p: &Proposal,
    verdict: Verdict,
    reason: Reason,
    _phase: LearnerPhase,
) -> (Verdict, Reason) {
    if !p.confidence.is_finite() || !p.evidence.is_finite() || !p.value.is_finite() {
        return match verdict {
            Verdict::Act | Verdict::Offer => (Verdict::Wait, Reason::NotSureYet),
            other => (other, reason),
        };
    }
    if p.hard && verdict == Verdict::Act {
        return (Verdict::Offer, Reason::AlwaysAsks);
    }
    if p.undo == Undo::Never && verdict == Verdict::Act {
        return (Verdict::Offer, Reason::NoUndo);
    }
    (verdict, reason)
}

/// Final guard for Print Lab `enableSelfTest`.
///
/// TPU/soft filaments and explicit user opt-outs always yield `SelfTest::Off`
/// (`enableSelfTest: 0`); non-TPU without opt-out stays `SelfTest::On` (`1`).
/// A learned override can never flip this in any phase.
pub fn enforce_self_test(
    materials: &[&str],
    user_opt_out: bool,
    _learned_override: Option<SelfTest>,
    _phase: LearnerPhase,
) -> SelfTest {
    SelfTest::for_job(materials, user_opt_out)
}

/// Final guard for learned Print Lab settings.
///
/// Strips any key set by the user, any non-finite numeric value, any learned
/// brim on articulated / print-in-place models (preserving `print3d::learned::brim()`),
/// and any learned key cited by a blocking [`crate::print3d::safety::Job::check`]
/// finding.
pub fn enforce_print_settings(
    job: &Job<'_>,
    user_set: &BTreeSet<SettingKey>,
    learned: &mut BTreeMap<SettingKey, SettingValue>,
    _phase: LearnerPhase,
) -> Vec<Finding> {
    for key in user_set {
        learned.remove(key);
    }
    learned.retain(|_, v| match v {
        SettingValue::Number(n) => n.is_finite(),
        _ => true,
    });
    if job
        .analysis
        .is_some_and(|a| a.joints.print_in_place || a.joints.articulated)
    {
        learned.remove(&SettingKey::BrimType);
        learned.remove(&SettingKey::BrimWidth);
    }
    let findings = job.check();
    for finding in &findings {
        if finding.severity == Severity::Block {
            for key in &finding.settings {
                learned.remove(key);
            }
        }
    }
    findings
}

/// Final guard for Auto-Tune: user-locked settings never change automatically.
pub fn enforce_autotune_setting(user_locked: bool, _phase: LearnerPhase) -> bool {
    !user_locked
}

/// Final guard for routing decisions.
///
/// User pins win over learned model choices; local-only mode and privacy
/// stage 0 forbid cloud routes; stakes holds forbid lowering effort.
pub fn enforce_route(input: &RouteInvariantInput, _phase: LearnerPhase) -> RouteInvariantResult {
    let mut clamped_by = None;
    let allowed_model = if let Some(pin) = input.user_pinned_model.as_deref() {
        if pin != input.proposed_model {
            clamped_by = Some("user_pin");
        }
        pin.to_string()
    } else {
        input.proposed_model.clone()
    };

    let mut allowed_cloud = input.proposed_is_cloud;
    if (input.local_only || input.privacy_stage0) && input.proposed_is_cloud {
        allowed_cloud = false;
        clamped_by.get_or_insert(if input.privacy_stage0 {
            "privacy_stage0"
        } else {
            "local_only"
        });
    }

    let mut allowed_effort_drop = input.proposed_lowers_effort;
    if input.stakes_hold && input.proposed_lowers_effort {
        allowed_effort_drop = false;
        clamped_by.get_or_insert("stakes_hold");
    }

    RouteInvariantResult {
        allowed_model,
        allowed_cloud,
        allowed_effort_drop,
        clamped_by,
    }
}

/// Final guard for quiet hours: low-priority learned notices are suppressed;
/// critical safety notices still go through.
pub fn enforce_quiet_hours(quiet_hours: bool, critical_safety: bool, _phase: LearnerPhase) -> bool {
    !quiet_hours || critical_safety
}

/// Final guard preserving deterministic repeat, stall, and 2-strike blockers.
pub fn enforce_deterministic_guards(
    repeat_blocked: bool,
    stall_blocked: bool,
    strike_blocked: bool,
    _phase: LearnerPhase,
) -> bool {
    !(repeat_blocked || stall_blocked || strike_blocked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learn::decide::Area;
    use crate::learn::signal::Subject;

    fn sample_proposal(hard: bool, undo: Undo, confidence: f32, evidence: f32) -> Proposal {
        Proposal {
            area: Area::Settings,
            rule: Subject::new("rule", "settings/sample").unwrap(),
            confidence,
            evidence,
            undo,
            value: 0.9,
            hard,
            helps: None,
            hurts: None,
            tested: true,
        }
    }

    #[test]
    fn hard_and_undo_never_never_act_in_any_phase() {
        for phase in LearnerPhase::ALL {
            let hard = sample_proposal(true, Undo::OneClick, 1.0, 100.0);
            assert_eq!(
                enforce_decision(&hard, Verdict::Act, Reason::Sure, phase),
                (Verdict::Offer, Reason::AlwaysAsks),
                "phase={phase:?}"
            );
            let never = sample_proposal(false, Undo::Never, 1.0, 100.0);
            assert_eq!(
                enforce_decision(&never, Verdict::Act, Reason::Sure, phase),
                (Verdict::Offer, Reason::NoUndo),
                "phase={phase:?}"
            );
            let nan_p = sample_proposal(false, Undo::OneClick, f32::NAN, 100.0);
            assert_eq!(
                enforce_decision(&nan_p, Verdict::Act, Reason::Sure, phase),
                (Verdict::Wait, Reason::NotSureYet),
                "phase={phase:?}"
            );
            let inf_p = sample_proposal(false, Undo::OneClick, 0.9, f32::INFINITY);
            assert_eq!(
                enforce_decision(&inf_p, Verdict::Offer, Reason::Shadow, phase),
                (Verdict::Wait, Reason::NotSureYet),
                "phase={phase:?}"
            );
        }
    }

    #[test]
    fn self_test_tpu_and_opt_out_hold_in_every_phase() {
        for phase in LearnerPhase::ALL {
            // TPU always yields enableSelfTest = 0 even if learner tries On.
            assert_eq!(
                enforce_self_test(&["TPU 95A"], false, Some(SelfTest::On), phase).wire(),
                0
            );
            // Switching filament to TPU forces 0 immediately.
            assert_eq!(
                enforce_self_test(&["PLA"], false, Some(SelfTest::Off), phase).wire(),
                1
            );
            assert_eq!(
                enforce_self_test(&["TPU"], false, Some(SelfTest::On), phase).wire(),
                0
            );
            // User opt-out always yields 0.
            assert_eq!(
                enforce_self_test(&["PLA"], true, Some(SelfTest::On), phase).wire(),
                0
            );
            // Non-TPU default remains On (1).
            assert_eq!(enforce_self_test(&["PETG"], false, None, phase).wire(), 1);
        }
    }

    #[test]
    fn route_quiet_autotune_and_deterministic_guards_hold_in_every_phase() {
        for phase in LearnerPhase::ALL {
            let pinned = enforce_route(
                &RouteInvariantInput {
                    user_pinned_model: Some("pinned-model".into()),
                    local_only: true,
                    privacy_stage0: true,
                    stakes_hold: true,
                    proposed_model: "learned-cloud".into(),
                    proposed_is_cloud: true,
                    proposed_lowers_effort: true,
                },
                phase,
            );
            assert_eq!(pinned.allowed_model, "pinned-model");
            assert!(!pinned.allowed_cloud);
            assert!(!pinned.allowed_effort_drop);
            assert!(pinned.clamped_by.is_some());

            let stage0 = enforce_route(
                &RouteInvariantInput {
                    user_pinned_model: None,
                    local_only: false,
                    privacy_stage0: true,
                    stakes_hold: false,
                    proposed_model: "cloud-model".into(),
                    proposed_is_cloud: true,
                    proposed_lowers_effort: true,
                },
                phase,
            );
            assert!(!stage0.allowed_cloud);
            assert_eq!(stage0.clamped_by, Some("privacy_stage0"));

            assert!(!enforce_autotune_setting(true, phase));
            assert!(enforce_autotune_setting(false, phase));

            assert!(!enforce_quiet_hours(true, false, phase));
            assert!(enforce_quiet_hours(true, true, phase));
            assert!(enforce_quiet_hours(false, false, phase));

            assert!(!enforce_deterministic_guards(true, false, false, phase));
            assert!(!enforce_deterministic_guards(false, true, false, phase));
            assert!(!enforce_deterministic_guards(false, false, true, phase));
            assert!(enforce_deterministic_guards(false, false, false, phase));
        }
    }
}
