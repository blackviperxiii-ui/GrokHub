//! Router R2b: route availability, latency escalation, and third-party providers (§14.4.5).
//!
//! Every connected candidate route (`included`, `premium`, `extra_spend`) is allowed
//! with no in-app usage limit or spend cap. A Fast variant (`autonomous_premium`) is
//! taken only while the user waits and speed matters ([`Latency`]), never for background,
//! automation, or proactive work.

use nyx_core::model_registry::cost_class::CostClass;

use crate::harness::Origin;

/// Steps in one user turn after which a chain counts as latency-bound.
pub const CHAIN_LATENCY_STEPS: u32 = 8;
/// A time-boxed task with less than this left is at risk.
pub const TIME_BOX_RISK_MS: u64 = 5 * 60 * 1000;

/// The three times speed is worth paying for, as explicit signals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latency {
    /// You typed this turn and are watching it run.
    pub waiting_live: bool,
    /// A long multi-step chain you are waiting on ([`CHAIN_LATENCY_STEPS`] or more steps).
    pub chain_latency_bound: bool,
    /// A time-boxed task is close to its limit ([`TIME_BOX_RISK_MS`]).
    pub time_box_at_risk: bool,
}

impl Latency {
    /// The rule id for the strongest condition that holds.
    pub fn rule(self) -> Option<&'static str> {
        if self.time_box_at_risk {
            Some("fast:time_box")
        } else if self.chain_latency_bound {
            Some("fast:chain")
        } else if self.waiting_live {
            Some("fast:waiting")
        } else {
            None
        }
    }

    /// From a call's own facts: who started it, how many steps this turn has
    /// run, and the task's deadline. Nothing but a typed turn waits live.
    pub fn of(
        origin: Origin,
        user_facing: bool,
        steps: u32,
        deadline_ms: Option<u64>,
        now_ms: u64,
    ) -> Self {
        let live = origin == Origin::User && user_facing;
        Self {
            waiting_live: live,
            chain_latency_bound: live && steps >= CHAIN_LATENCY_STEPS,
            time_box_at_risk: live
                && deadline_ms.is_some_and(|d| d.saturating_sub(now_ms) < TIME_BOX_RISK_MS),
        }
    }
}

/// What one call may route to (latency/background signals and third-party provider grants).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spend {
    pub latency: Latency,
    /// A `background:*` class, or work that automation or a proactive card started.
    pub background: bool,
    /// R3b: providers you added that this call may use: a key in the keyring
    /// and a destination grant covering the call's data. Empty for a call
    /// site that can't send to them (cabin calls, Grok Build turns).
    pub providers: Vec<String>,
    /// Sign in with ChatGPT is usable for this call's data (sign-in plus the
    /// OpenAI destination grant). False keeps `chatgpt/*` out of Auto.
    pub chatgpt_plan: bool,
}

/// Every connected native route (`included`, `premium`, `extra_spend`) is allowed
/// with no in-app money gate. Fast variants go through [`fast_verdict`], and
/// providers you added go through [`super::policy::approved`] (key and data grant).
pub fn allowed(class: CostClass, _key: &str, _spend: &Spend) -> bool {
    matches!(
        class,
        CostClass::Included | CostClass::Premium | CostClass::ExtraSpend
    )
}

/// Should this call take the Fast variant? `Ok(rule)` names the latency
/// condition; `Err(rule)` says why not.
pub fn fast_verdict(spend: &Spend) -> Result<&'static str, &'static str> {
    if spend.background {
        return Err("fast:background");
    }
    let Some(rule) = spend.latency.rule() else {
        return Err("fast:not_waiting");
    };
    Ok(rule)
}

/// Origins that are never you waiting: automation and proactive work.
pub fn background_origin(origin: Origin) -> bool {
    matches!(origin, Origin::Automation | Origin::Proactive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting() -> Spend {
        Spend {
            latency: Latency {
                waiting_live: true,
                ..Latency::default()
            },
            ..Spend::default()
        }
    }

    #[test]
    fn fast_only_when_you_wait_and_never_gated_by_budget() {
        assert_eq!(fast_verdict(&waiting()), Ok("fast:waiting"));
        assert_eq!(fast_verdict(&Spend::default()), Err("fast:not_waiting"));
        assert_eq!(
            fast_verdict(&Spend {
                background: true,
                ..waiting()
            }),
            Err("fast:background")
        );
        let chain = Spend {
            latency: Latency {
                waiting_live: true,
                chain_latency_bound: true,
                time_box_at_risk: false,
            },
            ..Spend::default()
        };
        assert_eq!(fast_verdict(&chain), Ok("fast:chain"));
    }

    #[test]
    fn latency_comes_only_from_a_typed_user_facing_turn() {
        let now = 1_000_000;
        assert_eq!(
            Latency::of(Origin::User, true, 1, None, now),
            Latency {
                waiting_live: true,
                ..Latency::default()
            }
        );
        assert_eq!(
            Latency::of(Origin::User, false, 20, Some(now + 1), now),
            Latency::default()
        );
        assert_eq!(
            Latency::of(Origin::Automation, true, 20, Some(now + 1), now),
            Latency::default()
        );
        assert_eq!(
            Latency::of(Origin::Proactive, true, 1, None, now),
            Latency::default()
        );
        let late = Latency::of(
            Origin::User,
            true,
            CHAIN_LATENCY_STEPS,
            Some(now + TIME_BOX_RISK_MS - 1),
            now,
        );
        assert_eq!(
            late,
            Latency {
                waiting_live: true,
                chain_latency_bound: true,
                time_box_at_risk: true
            }
        );
        assert_eq!(late.rule(), Some("fast:time_box"));
        assert!(
            !Latency::of(Origin::User, true, 1, Some(now + TIME_BOX_RISK_MS), now).time_box_at_risk
        );
        assert!(
            background_origin(Origin::Automation)
                && background_origin(Origin::Proactive)
                && !background_origin(Origin::User)
        );
    }

    #[test]
    fn premium_and_extra_spend_routes_are_allowed_without_grants() {
        let s = Spend::default();
        assert!(allowed(CostClass::Included, "", &s));
        assert!(allowed(CostClass::Premium, "premium:grok-heavy", &s));
        assert!(allowed(
            CostClass::Premium,
            "premium:grok-heavy+priority",
            &s
        ));
        assert!(allowed(CostClass::ExtraSpend, "extra_spend", &s));
        for c in [
            CostClass::NewProvider,
            CostClass::Unknown,
            CostClass::AutonomousPremium,
        ] {
            assert!(!allowed(c, c.as_str(), &s), "{c:?}");
        }
    }
}
