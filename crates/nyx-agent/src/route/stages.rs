//! Auto-Route's five stages: whether a turn runs on this computer's model or
//! on a frontier one. Pure and deterministic. The live path reads the inputs
//! from state it already holds, and [`super::Router::choose`] still owns which
//! model on that side takes the turn, so sign-ins, health, spend and the
//! no-cloud fallbacks apply as before.
//!
//! 0. Pins: local-only modes, the turn sent to a frontier model, Prefer Cloud.
//! 1. Resources: a busy, recovering, hot or low-battery machine.
//! 2. Size and difficulty against the hardware tier.
//! 3. The model a tool loop is on, and whether a local model is warm.
//! 4. Two strikes in a row on the device ([`crate::run`] counts them).

use nyx_core::hardware_tier::{HardwarePlan, HardwareTier};

/// Difficulty points a warm local model takes off a turn's score.
pub const WARM_BONUS: u8 = 12;
/// The share of the context ceiling a turn may fill and stay local.
pub const CTX_PERCENT: u64 = 85;
/// The longest prompt read worth waiting for on the device, in seconds.
pub const PREFILL_MAX_SECS: f64 = 10.0;
/// Coding prompt read allowance on Tier 0/1 hardware (gives `--cache-reuse` time to warm).
pub const CODING_PREFILL_MAX_SECS_LOW_TIER: f64 = 30.0;
/// Coding prompt read allowance on Tier 2/3 hardware.
pub const CODING_PREFILL_MAX_SECS_HIGH_TIER: f64 = 20.0;
/// This many pictures in one ask go to a frontier model on every tier.
pub const MANY_IMAGES: u32 = 3;

/// Maximum acceptable prompt prefill wait in seconds for `tier` and task kind.
pub fn prefill_max_secs(tier: HardwareTier, coding: bool) -> f64 {
    if !coding {
        return PREFILL_MAX_SECS;
    }
    match tier {
        HardwareTier::Tier0 | HardwareTier::Tier1 => CODING_PREFILL_MAX_SECS_LOW_TIER,
        HardwareTier::Tier2 | HardwareTier::Tier3 => CODING_PREFILL_MAX_SECS_HIGH_TIER,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Local,
    Frontier,
}

/// Why a turn went where it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Local only, offline, private data, 18+ or a local voice.
    LocalOnly,
    /// You asked for this turn on a frontier model.
    RetryFrontier,
    PreferCloud,
    /// Contended, recovering, hot, low battery or gaming.
    Contended,
    /// Research, debugging, multi-file code, plans and designs.
    OnlineKind,
    Context,
    Prefill,
    Images,
    Difficulty,
    /// Inside a tool loop: the model that started it keeps it.
    LoopLock,
    /// No local model is loaded: a load costs more than the turn saves.
    Cold,
    /// Casual chat starts the installed local model rather than leaving.
    ColdLoad,
    /// Two strikes in a row on the device.
    StruckOut,
    /// The device is free, warm and up to it.
    Fits,
}

/// Where the turn goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub side: Side,
    pub reason: Reason,
}

impl Verdict {
    fn local(reason: Reason) -> Option<Self> {
        Some(Self {
            side: Side::Local,
            reason,
        })
    }

    fn frontier(reason: Reason) -> Option<Self> {
        Some(Self {
            side: Side::Frontier,
            reason,
        })
    }

    /// The device was free and up to the turn, loaded or about to be.
    pub fn takes_it_here(self) -> bool {
        matches!(self.reason, Reason::Fits | Reason::ColdLoad)
    }

    /// The rule id the route log keeps.
    pub fn rule(self) -> &'static str {
        match self.reason {
            Reason::LocalOnly => "stage0:local_only",
            Reason::RetryFrontier => "stage0:retry_frontier",
            Reason::PreferCloud => "stage0:prefer_cloud",
            Reason::Contended => "stage1:contended",
            Reason::OnlineKind => "stage2:online_kind",
            Reason::Context => "stage2:context",
            Reason::Prefill => "stage2:prefill",
            Reason::Images => "stage2:images",
            Reason::Difficulty => "stage2:difficulty",
            Reason::LoopLock => "stage3:loop_lock",
            Reason::Cold => "stage3:cold",
            Reason::ColdLoad => "stage3:cold_load",
            Reason::Fits => "stage3:fits",
            Reason::StruckOut => "stage4:two_strikes",
        }
    }
}

/// What this machine takes, from its hardware plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub tier: HardwareTier,
    /// Tokens the KV cache holds.
    pub ctx_ceiling: u64,
    /// Scores at or above this go to a frontier model.
    pub bar: u8,
    /// Measured prompt speed, once the micro-benchmark ran.
    pub prefill_tok_s: Option<f64>,
}

impl Limits {
    /// The plan's limits. An engine running with a smaller window than the
    /// plan's ceiling holds only that much.
    pub fn of(plan: &HardwarePlan, window: Option<u64>) -> Self {
        let ceiling = u64::from(plan.ctx_ceiling);
        Self {
            tier: plan.tier,
            ctx_ceiling: window
                .filter(|c| *c > 0)
                .map_or(ceiling, |c| c.min(ceiling)),
            bar: plan.escalation,
            prefill_tok_s: plan.bench.as_ref().map(|b| b.prefill_tok_s),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageInput {
    pub local_only: bool,
    pub struck_out: bool,
    pub retry_frontier: bool,
    pub prefer_cloud: bool,
    pub contended: bool,
    /// The side the turn's earlier steps ran on. `None` at a turn's start.
    pub loop_side: Option<Side>,
    /// A local model is loaded and this turn may use it.
    pub warm: bool,
    /// Kept so callers can still say the ask used to be online-only.
    /// A fitting local model wins anyway.
    pub online_kind: bool,
    /// Coding turns get a tier-aware prefill allowance so repo context can warm the cache.
    pub coding: bool,
    /// The local governor is holding the device back.
    pub throttled: bool,
    /// The loaded model can't see pictures.
    pub blind: bool,
    /// Prompt tokens, after compaction.
    pub tokens: u64,
    /// The part of `tokens` the device drops when the prompt is too long.
    pub droppable: u64,
    pub images: u32,
    /// Difficulty, 0 to 100.
    pub score: u8,
    /// `None` until the hardware is profiled: only the pins, the resource
    /// gate, the loop lock and [`Self::casual`] decide then.
    pub limits: Option<Limits>,
    /// Set for casual chat a local model could answer, warm or not.
    pub casual: Option<Casual>,
}

/// Casual chat stays on this computer. The send path trims the older chat,
/// so its length never counts here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Casual {
    /// The ask still fits once the older chat is trimmed away.
    pub fits_trimmed: bool,
}

/// The side this call runs on, or `None` to leave it to the router's own rules.
pub fn decide(input: &StageInput) -> Option<Verdict> {
    if input.local_only {
        return Verdict::local(Reason::LocalOnly);
    }
    // Casual chat stays here even while a game, Prefer Cloud, or a retry
    // would otherwise send the turn away.
    if let Some(casual) = input.casual {
        return decide_casual(input, casual);
    }
    if input.struck_out {
        return Verdict::frontier(Reason::StruckOut);
    }
    if input.retry_frontier {
        return Verdict::frontier(Reason::RetryFrontier);
    }
    if input.prefer_cloud {
        return Verdict::frontier(Reason::PreferCloud);
    }
    // Before the loop lock: a busy machine has already unloaded the model.
    if input.contended {
        return Verdict::frontier(Reason::Contended);
    }
    match input.loop_side {
        Some(Side::Local) if input.warm => return Verdict::local(Reason::LoopLock),
        Some(Side::Local) => return Verdict::local(Reason::ColdLoad),
        Some(Side::Frontier) => return Verdict::frontier(Reason::LoopLock),
        None => {}
    }
    let limits = input.limits?;
    if input.throttled {
        return Verdict::frontier(Reason::Contended);
    }
    // Kind alone does not send a fitting turn away.
    let _ = input.online_kind;
    if input.tokens.saturating_sub(input.droppable) * 100 > limits.ctx_ceiling * CTX_PERCENT {
        return Verdict::frontier(Reason::Context);
    }
    // A prompt that fits is read whole; a longer one is cut down to fit.
    let room = limits
        .ctx_ceiling
        .saturating_sub(super::local_fit::reply_reserve(limits.ctx_ceiling));
    let read = input.tokens.min(room);
    let max_prefill = prefill_max_secs(limits.tier, input.coding);
    if limits
        .prefill_tok_s
        .is_some_and(|rate| rate > 0.0 && read as f64 / rate > max_prefill)
    {
        return Verdict::frontier(Reason::Prefill);
    }
    if too_many_images(input) {
        return Verdict::frontier(Reason::Images);
    }
    let bonus = if input.warm { WARM_BONUS } else { 0 };
    if input.score.saturating_sub(bonus) >= limits.bar {
        return Verdict::frontier(Reason::Difficulty);
    }
    if !input.warm {
        return Verdict::local(Reason::ColdLoad);
    }
    Verdict::local(Reason::Fits)
}

/// Casual chat stays on this computer. A cold model is started. Pictures,
/// a long window, difficulty, a busy GPU and Prefer Cloud do not send it away.
fn decide_casual(input: &StageInput, _casual: Casual) -> Option<Verdict> {
    Verdict::local(if input.warm {
        Reason::Fits
    } else {
        Reason::ColdLoad
    })
}

/// More pictures than the device should read, or one it can't.
fn too_many_images(input: &StageInput) -> bool {
    let sees_one = !input.blind && input.limits.is_none_or(|l| l.tier != HardwareTier::Tier0);
    input.images >= MANY_IMAGES || (input.images > 0 && !sees_one)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(tier: HardwareTier) -> Limits {
        Limits {
            tier,
            ctx_ceiling: u64::from(tier.band().ctx_max),
            bar: tier.band().escalation,
            prefill_tok_s: None,
        }
    }

    fn warm(tier: HardwareTier) -> StageInput {
        StageInput {
            warm: true,
            tokens: 1_000,
            limits: Some(limits(tier)),
            ..StageInput::default()
        }
    }

    fn rule(input: StageInput) -> Option<(Side, &'static str)> {
        decide(&input).map(|v| (v.side, v.rule()))
    }

    const TIER2: HardwareTier = HardwareTier::Tier2;

    #[test]
    fn a_free_warm_machine_takes_the_turn() {
        assert_eq!(rule(warm(TIER2)), Some((Side::Local, "stage3:fits")));
    }

    fn casual(tier: HardwareTier) -> StageInput {
        StageInput {
            casual: Some(Casual { fits_trimmed: true }),
            ..warm(tier)
        }
    }

    #[test]
    fn casual_chat_stays_here_cold_or_warm_and_however_long_the_chat_is() {
        for tier in [HardwareTier::Tier0, HardwareTier::Tier1, TIER2] {
            for (warm, want) in [(true, "stage3:fits"), (false, "stage3:cold_load")] {
                for (tokens, limits) in [
                    (900, Some(limits(tier))),
                    (200_000, Some(limits(tier))),
                    (200_000, None),
                ] {
                    let input = StageInput {
                        warm,
                        tokens,
                        limits,
                        score: 30,
                        ..casual(tier)
                    };
                    assert_eq!(rule(input), Some((Side::Local, want)), "{tier:?} {tokens}");
                }
            }
        }
    }

    #[test]
    fn casual_chat_stays_on_this_computer() {
        let calm = casual(HardwareTier::Tier1);
        for input in [
            StageInput {
                casual: Some(Casual {
                    fits_trimmed: false,
                }),
                ..calm
            },
            StageInput { images: 3, ..calm },
            StageInput {
                images: 1,
                blind: true,
                ..calm
            },
            StageInput { score: 67, ..calm },
            StageInput {
                throttled: true,
                ..calm
            },
            StageInput {
                prefer_cloud: true,
                ..calm
            },
            StageInput {
                contended: true,
                ..calm
            },
            StageInput {
                warm: false,
                ..calm
            },
        ] {
            let want = if input.warm {
                "stage3:fits"
            } else {
                "stage3:cold_load"
            };
            assert_eq!(rule(input), Some((Side::Local, want)), "{input:?}");
        }
    }

    #[test]
    fn local_only_wins_over_every_other_pin_and_gate() {
        let input = StageInput {
            local_only: true,
            struck_out: true,
            retry_frontier: true,
            prefer_cloud: true,
            contended: true,
            score: 100,
            ..warm(TIER2)
        };
        assert_eq!(rule(input), Some((Side::Local, "stage0:local_only")));
    }

    #[test]
    fn the_cloud_pins_and_a_busy_machine_break_a_local_loop() {
        let in_loop = StageInput {
            loop_side: Some(Side::Local),
            ..warm(TIER2)
        };
        for (input, want) in [
            (
                StageInput {
                    struck_out: true,
                    ..in_loop
                },
                "stage4:two_strikes",
            ),
            (
                StageInput {
                    retry_frontier: true,
                    ..in_loop
                },
                "stage0:retry_frontier",
            ),
            (
                StageInput {
                    prefer_cloud: true,
                    ..in_loop
                },
                "stage0:prefer_cloud",
            ),
            (
                StageInput {
                    contended: true,
                    ..in_loop
                },
                "stage1:contended",
            ),
        ] {
            assert_eq!(rule(input), Some((Side::Frontier, want)));
        }
    }

    #[test]
    fn the_pins_and_the_resource_gate_need_no_hardware_plan() {
        let unprofiled = StageInput {
            limits: None,
            ..warm(TIER2)
        };
        assert_eq!(rule(unprofiled), None);
        assert_eq!(
            rule(StageInput {
                contended: true,
                ..unprofiled
            }),
            Some((Side::Frontier, "stage1:contended"))
        );
        assert_eq!(
            rule(StageInput {
                loop_side: Some(Side::Local),
                ..unprofiled
            }),
            Some((Side::Local, "stage3:loop_lock"))
        );
    }

    #[test]
    fn a_turn_past_85_percent_of_the_context_goes_to_a_frontier_model() {
        let at = |tokens| {
            rule(StageInput {
                tokens,
                ..warm(HardwareTier::Tier0)
            })
        };
        // 85% of Tier 0's 8,192 tokens is 6,963.2.
        assert_eq!(at(6_963), Some((Side::Local, "stage3:fits")));
        assert_eq!(at(6_964), Some((Side::Frontier, "stage2:context")));
    }

    #[test]
    fn a_prompt_read_over_ten_seconds_goes_to_a_frontier_model() {
        let at = |tokens| {
            let input = warm(TIER2);
            rule(StageInput {
                tokens,
                limits: input.limits.map(|l| Limits {
                    prefill_tok_s: Some(400.0),
                    ..l
                }),
                ..input
            })
        };
        assert_eq!(at(4_000), Some((Side::Local, "stage3:fits")));
        assert_eq!(at(4_001), Some((Side::Frontier, "stage2:prefill")));
        // Guidance the device could drop is still read while the prompt fits.
        let guided = warm(TIER2);
        assert_eq!(
            rule(StageInput {
                tokens: 8_000,
                droppable: 6_000,
                limits: guided.limits.map(|l| Limits {
                    prefill_tok_s: Some(400.0),
                    ..l
                }),
                ..guided
            }),
            Some((Side::Frontier, "stage2:prefill"))
        );
    }

    #[test]
    fn pictures_leave_tier_0_at_one_and_every_tier_at_three() {
        let at = |tier, images| {
            rule(StageInput {
                images,
                ..warm(tier)
            })
        };
        let images = Some((Side::Frontier, "stage2:images"));
        let fits = Some((Side::Local, "stage3:fits"));
        assert_eq!(at(HardwareTier::Tier0, 1), images);
        assert_eq!(at(HardwareTier::Tier1, 2), fits);
        assert_eq!(at(HardwareTier::Tier1, 3), images);
        assert_eq!(at(HardwareTier::Tier3, 3), images);
        let blind = StageInput {
            images: 1,
            blind: true,
            ..warm(HardwareTier::Tier3)
        };
        assert_eq!(rule(blind), images);
    }

    #[test]
    fn a_warm_model_takes_12_points_off_every_tiers_bar() {
        for (tier, last_local) in [
            (HardwareTier::Tier0, 46),
            (HardwareTier::Tier1, 66),
            (HardwareTier::Tier2, 86),
            (HardwareTier::Tier3, 96),
        ] {
            let at = |score| {
                rule(StageInput {
                    score,
                    ..warm(tier)
                })
            };
            assert_eq!(at(last_local), Some((Side::Local, "stage3:fits")));
            assert_eq!(
                at(last_local + 1),
                Some((Side::Frontier, "stage2:difficulty"))
            );
        }
    }

    #[test]
    fn a_cold_machine_starts_a_fitting_model_before_it_leaves() {
        for (tier, bar) in [
            (HardwareTier::Tier0, 35),
            (HardwareTier::Tier1, 55),
            (HardwareTier::Tier2, 75),
            (HardwareTier::Tier3, 85),
        ] {
            let at = |score| {
                rule(StageInput {
                    warm: false,
                    score,
                    ..warm(tier)
                })
            };
            assert_eq!(at(bar - 1), Some((Side::Local, "stage3:cold_load")));
            assert_eq!(at(bar), Some((Side::Frontier, "stage2:difficulty")));
        }
    }

    #[test]
    fn a_throttled_governor_sends_new_turns_away_but_not_a_running_loop() {
        let throttled = StageInput {
            throttled: true,
            ..warm(TIER2)
        };
        assert_eq!(rule(throttled), Some((Side::Frontier, "stage1:contended")));
        assert_eq!(
            rule(StageInput {
                loop_side: Some(Side::Local),
                ..throttled
            }),
            Some((Side::Local, "stage3:loop_lock"))
        );
    }

    #[test]
    fn a_tool_loop_keeps_its_side_whatever_the_turn_grows_into() {
        let grown = StageInput {
            tokens: 1_000_000,
            images: 9,
            score: 100,
            online_kind: true,
            ..warm(TIER2)
        };
        for side in [Side::Local, Side::Frontier] {
            let input = StageInput {
                loop_side: Some(side),
                ..grown
            };
            assert_eq!(rule(input), Some((side, "stage3:loop_lock")));
        }
        // The next turn is judged fresh. Pictures the device should not
        // read still leave; the ask kind alone does not.
        assert_eq!(rule(grown), Some((Side::Frontier, "stage2:context")));
    }

    #[test]
    fn a_loop_whose_local_model_was_unloaded_starts_it_again() {
        let input = StageInput {
            loop_side: Some(Side::Local),
            warm: false,
            ..warm(TIER2)
        };
        assert_eq!(rule(input), Some((Side::Local, "stage3:cold_load")));
    }

    #[test]
    fn coding_turns_get_tier_aware_prefill_ceilings_and_offline_never_enforces_them() {
        let at = |tier, coding, local_only, tokens, rate| {
            let input = warm(tier);
            rule(StageInput {
                coding,
                local_only,
                tokens,
                limits: input.limits.map(|l| Limits {
                    prefill_tok_s: Some(rate),
                    ..l
                }),
                ..input
            })
        };
        // Non-coding stays at 10s.
        assert_eq!(prefill_max_secs(HardwareTier::Tier0, false), 10.0);
        assert_eq!(prefill_max_secs(HardwareTier::Tier2, false), 10.0);
        // Coding: 30s on Tier 0/1, 20s on Tier 2/3.
        assert_eq!(prefill_max_secs(HardwareTier::Tier0, true), 30.0);
        assert_eq!(prefill_max_secs(HardwareTier::Tier1, true), 30.0);
        assert_eq!(prefill_max_secs(HardwareTier::Tier2, true), 20.0);
        assert_eq!(prefill_max_secs(HardwareTier::Tier3, true), 20.0);
        // Tier 0 coding at 100 tok/s: 3000 tokens = 30s fits, 3001 leaves.
        assert_eq!(
            at(HardwareTier::Tier0, true, false, 3_000, 100.0),
            Some((Side::Local, "stage3:fits"))
        );
        assert_eq!(
            at(HardwareTier::Tier0, true, false, 3_001, 100.0),
            Some((Side::Frontier, "stage2:prefill"))
        );
        // Tier 2 coding at 100 tok/s: 2000 tokens = 20s fits, 2001 leaves.
        assert_eq!(
            at(HardwareTier::Tier2, true, false, 2_000, 100.0),
            Some((Side::Local, "stage3:fits"))
        );
        assert_eq!(
            at(HardwareTier::Tier2, true, false, 2_001, 100.0),
            Some((Side::Frontier, "stage2:prefill"))
        );
        // Offline never enforces prefill.
        assert_eq!(
            at(HardwareTier::Tier0, true, true, 6_000, 10.0),
            Some((Side::Local, "stage0:local_only"))
        );
    }

    #[test]
    fn cold_coding_turn_on_tier2_and_tier3_starts_local_when_not_contended() {
        for tier in [HardwareTier::Tier2, HardwareTier::Tier3] {
            let input = StageInput {
                warm: false,
                coding: true,
                contended: false,
                score: 60,
                ..warm(tier)
            };
            assert_eq!(
                rule(input),
                Some((Side::Local, "stage3:cold_load")),
                "{tier:?}"
            );
            let busy = StageInput {
                contended: true,
                ..input
            };
            assert_eq!(
                rule(busy),
                Some((Side::Frontier, "stage1:contended")),
                "{tier:?}"
            );
        }
    }
}
