//! Order 0.1195: pure toggle-free `auto_route` decision table,
//! gaming guard, and usage-visibility-only snapshot.
//!
//! Default-on whenever `Local first` is off (`is_active(false) == true`).

use serde::{Deserialize, Serialize};

use super::connectivity::NetState;

pub const OFFLINE_GAMING_MSG: &str =
    "Offline while gaming — paused so no local model loads onto the GPU.";
pub const HYBRID_MIN_STEPS: u32 = 3;
pub const HYBRID_MIN_MARGIN: f64 = 0.15;

thread_local! {
    static TEST_ENABLED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Active whenever `Local first` is off (and `#[cfg(test)]` hasn't forced it off).
pub fn is_active(local_first: bool) -> bool {
    if let Some(v) = TEST_ENABLED.with(std::cell::Cell::get) {
        return v;
    }
    !local_first
}

#[cfg(test)]
pub struct ForceAutoRouteGuard(Option<bool>);

#[cfg(test)]
impl ForceAutoRouteGuard {
    pub fn set(on: Option<bool>) -> Self {
        Self(TEST_ENABLED.with(|cell| cell.replace(on)))
    }
}

#[cfg(test)]
impl Drop for ForceAutoRouteGuard {
    fn drop(&mut self) {
        TEST_ENABLED.with(|cell| cell.set(self.0));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoMode {
    Single,
    PlanExecute,
}

/// Logged usage/data visibility snapshot ONLY. Never gates, caps, throttles,
/// downgrades, or refuses any route, effort, planner output, prefetch, or prewarm.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub metered_connection: bool,
    pub plan_pool_remaining_pct: Option<u8>,
    pub openrouter_remaining_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnlineCandidate {
    pub provider: String,
    pub model: String,
    pub is_prepaid_or_plan: bool,
    pub supports_tools: bool,
    pub estimated_cost_usd: f64,
    pub quality_score: f64,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalCandidate {
    pub model: String,
    pub supports_tools: bool,
    pub fits_vram: bool,
    pub is_warm: bool,
    pub malformed_over_threshold: bool,
    pub cpu_tiny_model: Option<String>,
    /// Dedicated uncensored/abliterated route tag (catalog subset).
    pub uncensored: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HybridEstimate {
    pub planned_steps: u32,
    pub single_online_ms: u64,
    pub single_online_cost_usd: f64,
    pub hybrid_total_ms: u64,
    pub hybrid_total_cost_usd: f64,
    pub local_tok_s: Option<f64>,
}

impl HybridEstimate {
    /// True when hybrid beats a single online run on both latency and cost by
    /// at least [`HYBRID_MIN_MARGIN`].
    pub fn beats_single_online(&self) -> bool {
        if self.planned_steps < HYBRID_MIN_STEPS
            || self.single_online_ms == 0
            || !self.single_online_cost_usd.is_finite()
            || self.single_online_cost_usd <= 0.0
            || !self.hybrid_total_cost_usd.is_finite()
            || self
                .local_tok_s
                .is_some_and(|tps| !tps.is_finite() || tps <= 0.0)
        {
            return false;
        }
        let max_ms = (self.single_online_ms as f64) * (1.0 - HYBRID_MIN_MARGIN);
        let max_cost = self.single_online_cost_usd * (1.0 - HYBRID_MIN_MARGIN);
        (self.hybrid_total_ms as f64) <= max_ms && self.hybrid_total_cost_usd <= max_cost
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoTarget {
    Online { provider: String, model: String },
    Local { model: String, cpu_only: bool },
    OfflineGamingHold { message: String },
    CodeHoldsSidecar { message: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoDecision {
    pub target: AutoTarget,
    pub effort: Option<String>,
    pub mode: AutoMode,
    pub rule: &'static str,
    pub cancel_prewarm: bool,
    pub gpu_load_allowed: bool,
    pub planner_model: Option<String>,
    pub executor_model: Option<String>,
    pub usage: UsageSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetGpuCandidate {
    pub hub_id: String,
    pub hub_name: String,
    pub model: String,
    pub tier: String,
}

#[derive(Debug, Clone, Default)]
pub struct AutoCtx<'a> {
    pub is_code: bool,
    pub local_first: bool,
    pub connectivity: NetState,
    pub gaming: bool,
    pub online_candidates: Vec<OnlineCandidate>,
    pub local: Option<LocalCandidate>,
    /// Best dedicated uncensored local on disk for refusal-prone asks.
    pub uncensored_local: Option<LocalCandidate>,
    /// Ask is Explicit 18+ / otherwise likely refused by standard models.
    pub refusal_prone: bool,
    pub code_holds_sidecar: bool,
    pub big_or_multi_step: bool,
    pub planned_steps: u32,
    pub hybrid: Option<HybridEstimate>,
    pub usage: UsageSnapshot,
    pub default_effort: Option<&'a str>,
    /// True for `T0`/`T1` or `DeviceProfile::low_end()` paired client PCs.
    pub weak_client: bool,
    /// Paired online `T2+` Fleet host GPU available over pinned TLS.
    pub fleet_gpu: Option<FleetGpuCandidate>,
}

fn finite_score(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn pick_best_online(candidates: &[OnlineCandidate], is_code: bool) -> Option<&OnlineCandidate> {
    candidates.iter().max_by(|a, b| {
        let tools_a = !is_code || a.supports_tools;
        let tools_b = !is_code || b.supports_tools;
        tools_a
            .cmp(&tools_b)
            .then_with(|| {
                finite_score(a.quality_score, f64::NEG_INFINITY)
                    .total_cmp(&finite_score(b.quality_score, f64::NEG_INFINITY))
            })
            .then_with(|| a.is_prepaid_or_plan.cmp(&b.is_prepaid_or_plan))
            .then_with(|| {
                finite_score(b.estimated_cost_usd, f64::INFINITY)
                    .total_cmp(&finite_score(a.estimated_cost_usd, f64::INFINITY))
            })
    })
}

/// Cheapest candidate first, so a free cloud model beats a frontier plan.
/// A plan only breaks a tie on cost.
fn pick_small_online(candidates: &[OnlineCandidate], is_code: bool) -> Option<&OnlineCandidate> {
    candidates.iter().min_by(|a, b| {
        let tools_a = !is_code || a.supports_tools;
        let tools_b = !is_code || b.supports_tools;
        tools_b
            .cmp(&tools_a)
            .then_with(|| {
                finite_score(a.estimated_cost_usd, f64::INFINITY)
                    .total_cmp(&finite_score(b.estimated_cost_usd, f64::INFINITY))
            })
            .then_with(|| b.is_prepaid_or_plan.cmp(&a.is_prepaid_or_plan))
            .then_with(|| {
                finite_score(b.quality_score, f64::NEG_INFINITY)
                    .total_cmp(&finite_score(a.quality_score, f64::NEG_INFINITY))
            })
    })
}

fn effort_for(c: Option<&OnlineCandidate>, fallback: Option<&str>) -> Option<String> {
    c.and_then(|x| x.effort.clone())
        .or_else(|| fallback.map(str::to_string))
}

/// Tag a live `Router` decision with the corresponding `auto:*` rule when the
/// Slice 1 `auto_route` flag is active for telemetry/eval inspection.
pub(crate) fn live_rule_tag(
    input: &super::RouteInput<'_>,
    route: &super::Route,
    size: super::sizing::TaskSize,
    planned_steps: u32,
) -> &'static str {
    if route.rule_ids.iter().any(|r| r == "chat:code_holds_local") {
        return "chat:code_holds_local";
    }
    if route.rule_ids.iter().any(|r| r == "auto:uncensored") {
        return "auto:uncensored";
    }
    if input.local.offline || super::local::is_local(&route.model) {
        return if input.local.offline
            || route.provider == super::local::PROVIDER_LOCAL
                && route
                    .rule_ids
                    .iter()
                    .any(|r| r.starts_with("offline:") || r == "local:cloud_down")
        {
            "auto:offline_local"
        } else {
            "auto:small_fit"
        };
    }
    if planned_steps >= HYBRID_MIN_STEPS
        || matches!(
            size,
            super::sizing::TaskSize::Medium | super::sizing::TaskSize::Long
        )
    {
        "auto:big_online"
    } else {
        "auto:small_fit"
    }
}

/// Pure precedence table for intelligent automatic routing.
/// `usage` is carried through for logging/visibility and never alters decisions.
pub fn auto_route(_ask: &str, ctx: &AutoCtx<'_>) -> AutoDecision {
    let usage = ctx.usage.clone();

    // 0a. Refusal-prone (Explicit 18+): go straight to a dedicated uncensored
    //     local when one fits — never spend a standard online/stock model first.
    //     [`super::refusal_retry`] stays the safety-net if something still refuses.
    if ctx.refusal_prone && !ctx.gaming {
        let pick = ctx
            .uncensored_local
            .as_ref()
            .filter(|l| l.fits_vram)
            .or_else(|| ctx.local.as_ref().filter(|l| l.uncensored && l.fits_vram));
        if let Some(loc) = pick {
            if ctx.is_code || !ctx.code_holds_sidecar {
                return AutoDecision {
                    target: AutoTarget::Local {
                        model: loc.model.clone(),
                        cpu_only: false,
                    },
                    effort: ctx.default_effort.map(str::to_string),
                    mode: AutoMode::Single,
                    rule: "auto:uncensored",
                    cancel_prewarm: false,
                    gpu_load_allowed: true,
                    planner_model: None,
                    executor_model: None,
                    usage,
                };
            }
        }
    }

    // 0. Weak paired client PC (`T0`/`T1` or `DeviceProfile::low_end()`) borrows
    //    an online `T2+` Fleet host GPU over pinned TLS (`local:fleet_gpu`)
    //    without loading any local GPU model on this client.
    if ctx.weak_client
        && (!ctx.big_or_multi_step
            || ctx.local_first
            || ctx.connectivity == NetState::Offline
            || ctx.online_candidates.is_empty())
    {
        if let Some(fg) = ctx.fleet_gpu.as_ref() {
            return AutoDecision {
                target: AutoTarget::Local {
                    model: fg.model.clone(),
                    cpu_only: false,
                },
                effort: ctx.default_effort.map(str::to_string),
                mode: AutoMode::Single,
                rule: "local:fleet_gpu",
                cancel_prewarm: false,
                gpu_load_allowed: false,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
    }

    // Local first toggle (while retained for Slice 1..3) wins when a local
    // model exists, fits VRAM, and neither gaming nor a held sidecar blocks it.
    if ctx.local_first && !ctx.gaming && (ctx.is_code || !ctx.code_holds_sidecar) {
        if let Some(loc) = ctx.local.as_ref().filter(|l| l.fits_vram) {
            return AutoDecision {
                target: AutoTarget::Local {
                    model: loc.model.clone(),
                    cpu_only: false,
                },
                effort: ctx.default_effort.map(str::to_string),
                mode: AutoMode::Single,
                rule: "code:local_only",
                cancel_prewarm: false,
                gpu_load_allowed: true,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
    }

    // 1. Offline or no cloud route: local only, or CPU-tiny / hold while gaming.
    let no_cloud = ctx.connectivity == NetState::Offline || ctx.online_candidates.is_empty();
    if no_cloud {
        if ctx.gaming {
            let target = match ctx.local.as_ref().and_then(|l| l.cpu_tiny_model.clone()) {
                Some(cpu_model) => AutoTarget::Local {
                    model: cpu_model,
                    cpu_only: true,
                },
                None => AutoTarget::OfflineGamingHold {
                    message: OFFLINE_GAMING_MSG.to_string(),
                },
            };
            return AutoDecision {
                target,
                effort: None,
                mode: AutoMode::Single,
                rule: "auto:offline_gaming_hold",
                cancel_prewarm: true,
                gpu_load_allowed: false,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
        if !ctx.is_code && ctx.code_holds_sidecar {
            return AutoDecision {
                target: AutoTarget::CodeHoldsSidecar {
                    message: super::CHAT_CODE_HOLDS_LOCAL_MSG.to_string(),
                },
                effort: None,
                mode: AutoMode::Single,
                rule: "chat:code_holds_local",
                cancel_prewarm: false,
                gpu_load_allowed: false,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
        if let Some(loc) = ctx.local.as_ref() {
            return AutoDecision {
                target: AutoTarget::Local {
                    model: loc.model.clone(),
                    cpu_only: false,
                },
                effort: ctx.default_effort.map(str::to_string),
                mode: AutoMode::Single,
                rule: "auto:offline_local",
                cancel_prewarm: false,
                gpu_load_allowed: true,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
        return AutoDecision {
            target: AutoTarget::OfflineGamingHold {
                message: "Offline with no installed local model.".to_string(),
            },
            effort: None,
            mode: AutoMode::Single,
            rule: "auto:offline_local",
            cancel_prewarm: false,
            gpu_load_allowed: false,
            planner_model: None,
            executor_model: None,
            usage,
        };
    }

    let big = ctx.big_or_multi_step || ctx.planned_steps >= HYBRID_MIN_STEPS;

    // 2. Gaming (online): never load or warm local GPU; cancel prewarm.
    // A small ask takes the cheapest cloud model, a big one the strongest.
    if ctx.gaming {
        let pick = if big {
            pick_best_online(&ctx.online_candidates, ctx.is_code)
        } else {
            pick_small_online(&ctx.online_candidates, ctx.is_code)
        }
        .expect("non-empty online");
        return AutoDecision {
            target: AutoTarget::Online {
                provider: pick.provider.clone(),
                model: pick.model.clone(),
            },
            effort: effort_for(Some(pick), ctx.default_effort),
            mode: AutoMode::Single,
            rule: "auto:gaming_online",
            cancel_prewarm: true,
            gpu_load_allowed: false,
            planner_model: None,
            executor_model: None,
            usage,
        };
    }

    // 3 & 4. Big or multi-step ask -> Hybrid PlanExecute when eligible & winning,
    // else Big online.
    if big {
        let best = pick_best_online(&ctx.online_candidates, ctx.is_code).expect("non-empty online");
        let local_exec_ok = (ctx.is_code || !ctx.code_holds_sidecar)
            && ctx
                .local
                .as_ref()
                .is_some_and(|l| l.fits_vram && l.supports_tools && !l.malformed_over_threshold);
        let hybrid_wins = ctx.planned_steps >= HYBRID_MIN_STEPS
            && local_exec_ok
            && ctx
                .hybrid
                .as_ref()
                .is_some_and(HybridEstimate::beats_single_online);
        if hybrid_wins {
            let local_id = ctx.local.as_ref().expect("checked").model.clone();
            return AutoDecision {
                target: AutoTarget::Online {
                    provider: best.provider.clone(),
                    model: best.model.clone(),
                },
                effort: effort_for(Some(best), ctx.default_effort),
                mode: AutoMode::PlanExecute,
                rule: "auto:plan_execute",
                cancel_prewarm: false,
                gpu_load_allowed: true,
                planner_model: Some(best.model.clone()),
                executor_model: Some(local_id),
                usage,
            };
        }
        return AutoDecision {
            target: AutoTarget::Online {
                provider: best.provider.clone(),
                model: best.model.clone(),
            },
            effort: effort_for(Some(best), ctx.default_effort),
            mode: AutoMode::Single,
            rule: "auto:big_online",
            cancel_prewarm: false,
            gpu_load_allowed: ctx.is_code || !ctx.code_holds_sidecar,
            planner_model: None,
            executor_model: None,
            usage,
        };
    }

    // 5. Small ask: Code may use warm reliable local; Chat stays online-first;
    // otherwise cheapest good fit (a plan breaks a tie on cost).
    if ctx.is_code {
        if let Some(loc) = ctx
            .local
            .as_ref()
            .filter(|l| l.is_warm && l.fits_vram && l.supports_tools && !l.malformed_over_threshold)
        {
            return AutoDecision {
                target: AutoTarget::Local {
                    model: loc.model.clone(),
                    cpu_only: false,
                },
                effort: ctx.default_effort.map(str::to_string),
                mode: AutoMode::Single,
                rule: "auto:small_fit",
                cancel_prewarm: false,
                gpu_load_allowed: true,
                planner_model: None,
                executor_model: None,
                usage,
            };
        }
    }

    let small = pick_small_online(&ctx.online_candidates, ctx.is_code).expect("non-empty online");
    AutoDecision {
        target: AutoTarget::Online {
            provider: small.provider.clone(),
            model: small.model.clone(),
        },
        effort: effort_for(Some(small), ctx.default_effort),
        mode: AutoMode::Single,
        rule: "auto:small_fit",
        cancel_prewarm: false,
        gpu_load_allowed: ctx.is_code || !ctx.code_holds_sidecar,
        planner_model: None,
        executor_model: None,
        usage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn online(
        provider: &str,
        model: &str,
        prepaid: bool,
        cost: f64,
        score: f64,
    ) -> OnlineCandidate {
        OnlineCandidate {
            provider: provider.into(),
            model: model.into(),
            is_prepaid_or_plan: prepaid,
            supports_tools: true,
            estimated_cost_usd: cost,
            quality_score: score,
            effort: Some("medium".into()),
        }
    }

    fn local(model: &str, warm: bool) -> LocalCandidate {
        LocalCandidate {
            model: model.into(),
            supports_tools: true,
            fits_vram: true,
            is_warm: warm,
            malformed_over_threshold: false,
            cpu_tiny_model: None,
            uncensored: false,
        }
    }

    fn uncensored_local(model: &str) -> LocalCandidate {
        let mut l = local(model, true);
        l.uncensored = true;
        l
    }

    fn base_ctx() -> AutoCtx<'static> {
        AutoCtx {
            is_code: false,
            local_first: false,
            connectivity: NetState::Online,
            gaming: false,
            online_candidates: vec![
                online(
                    "openrouter",
                    "openrouter/nvidia/nemotron:free",
                    true,
                    0.0,
                    0.7,
                ),
                online("xai", "grok-4.7", true, 0.02, 0.95),
            ],
            local: Some(local("local:qwen-coder", true)),
            uncensored_local: None,
            refusal_prone: false,
            code_holds_sidecar: false,
            big_or_multi_step: false,
            planned_steps: 1,
            hybrid: None,
            usage: UsageSnapshot::default(),
            default_effort: Some("low"),
            weak_client: false,
            fleet_gpu: None,
        }
    }

    #[test]
    fn refusal_prone_ask_routes_to_dedicated_uncensored_local() {
        let mut ctx = base_ctx();
        ctx.refusal_prone = true;
        ctx.uncensored_local = Some(uncensored_local("local:muse-glimmer"));
        let d = auto_route("talk dirty to me, I'm horny", &ctx);
        assert_eq!(d.rule, "auto:uncensored");
        assert_eq!(
            d.target,
            AutoTarget::Local {
                model: "local:muse-glimmer".into(),
                cpu_only: false
            }
        );
        assert!(d.gpu_load_allowed);
        // Does not pick the prepaid online flagship first.
        assert!(!matches!(d.target, AutoTarget::Online { .. }));
    }

    #[test]
    fn refusal_prone_without_uncensored_falls_through_to_normal_routing() {
        let mut ctx = base_ctx();
        ctx.refusal_prone = true;
        ctx.uncensored_local = None;
        ctx.local.as_mut().unwrap().uncensored = false;
        let d = auto_route("talk dirty to me, I'm horny", &ctx);
        assert_ne!(d.rule, "auto:uncensored");
    }

    #[test]
    fn offline_routes_local_only() {
        let mut ctx = base_ctx();
        ctx.connectivity = NetState::Offline;
        let d = auto_route("summarize", &ctx);
        assert_eq!(d.rule, "auto:offline_local");
        assert!(matches!(
            d.target,
            AutoTarget::Local {
                cpu_only: false,
                ..
            }
        ));
    }

    #[test]
    fn offline_while_gaming_never_loads_gpu() {
        let mut ctx = base_ctx();
        ctx.connectivity = NetState::Offline;
        ctx.gaming = true;
        let hold = auto_route("summarize", &ctx);
        assert_eq!(hold.rule, "auto:offline_gaming_hold");
        assert!(!hold.gpu_load_allowed);
        assert!(hold.cancel_prewarm);
        assert!(matches!(hold.target, AutoTarget::OfflineGamingHold { .. }));

        // With a CPU-only tiny model configured, still zero GPU load.
        ctx.local.as_mut().unwrap().cpu_tiny_model = Some("local:tiny-cpu".into());
        let cpu = auto_route("summarize", &ctx);
        assert_eq!(cpu.rule, "auto:offline_gaming_hold");
        assert!(!cpu.gpu_load_allowed);
        assert_eq!(
            cpu.target,
            AutoTarget::Local {
                model: "local:tiny-cpu".into(),
                cpu_only: true
            }
        );
    }

    #[test]
    fn gaming_online_cancels_prewarm_and_never_uses_warm_local() {
        let mut ctx = base_ctx();
        ctx.is_code = true;
        ctx.gaming = true;
        ctx.local.as_mut().unwrap().is_warm = true;
        let d = auto_route("quick tweak", &ctx);
        assert_eq!(d.rule, "auto:gaming_online");
        assert!(d.cancel_prewarm);
        assert!(!d.gpu_load_allowed);
        assert!(matches!(d.target, AutoTarget::Online { .. }));
    }

    /// A game is running, with a free model that is not on a plan next to a
    /// frontier plan model, and a warm local model that must stay unused.
    fn gaming_ctx() -> AutoCtx<'static> {
        let mut ctx = base_ctx();
        ctx.gaming = true;
        ctx.online_candidates = vec![
            online("xai", "grok-4.7", true, 0.02, 0.95),
            online(
                "openrouter",
                "openrouter/nvidia/nemotron:free",
                false,
                0.0,
                0.7,
            ),
        ];
        ctx
    }

    fn assert_gaming_online(ctx: &AutoCtx<'_>, provider: &str, model: &str) {
        let d = auto_route("ask", ctx);
        assert_eq!(
            d.target,
            AutoTarget::Online {
                provider: provider.into(),
                model: model.into()
            }
        );
        assert_eq!(d.rule, "auto:gaming_online");
        assert_eq!(d.mode, AutoMode::Single);
        assert!(d.cancel_prewarm);
        assert!(!d.gpu_load_allowed);
    }

    #[test]
    fn gaming_small_ask_takes_the_free_model_in_chat_and_code() {
        let mut ctx = gaming_ctx();
        for is_code in [false, true] {
            ctx.is_code = is_code;
            for steps in [1, 2] {
                ctx.planned_steps = steps;
                assert_gaming_online(&ctx, "openrouter", "openrouter/nvidia/nemotron:free");
            }
        }
    }

    #[test]
    fn gaming_big_or_multi_step_ask_takes_the_frontier_model() {
        let mut big = gaming_ctx();
        big.big_or_multi_step = true;
        assert_gaming_online(&big, "xai", "grok-4.7");

        let mut multi_step = gaming_ctx();
        multi_step.planned_steps = 3;
        assert_gaming_online(&multi_step, "xai", "grok-4.7");
    }

    #[test]
    fn gaming_small_code_ask_skips_a_free_model_without_tools() {
        let mut ctx = gaming_ctx();
        ctx.is_code = true;
        ctx.online_candidates[1].supports_tools = false;
        assert_gaming_online(&ctx, "xai", "grok-4.7");
    }

    #[test]
    fn big_five_step_ask_routes_big_online() {
        let mut ctx = base_ctx();
        ctx.big_or_multi_step = true;
        ctx.planned_steps = 5;
        let d = auto_route("refactor workspace", &ctx);
        assert_eq!(d.rule, "auto:big_online");
        assert_eq!(d.mode, AutoMode::Single);
        assert_eq!(
            d.target,
            AutoTarget::Online {
                provider: "xai".into(),
                model: "grok-4.7".into()
            }
        );
    }

    #[test]
    fn hybrid_plan_execute_triggers_when_estimate_wins_and_falls_back_when_it_loses() {
        let mut ctx = base_ctx();
        ctx.big_or_multi_step = true;
        ctx.planned_steps = 4;
        ctx.hybrid = Some(HybridEstimate {
            planned_steps: 4,
            single_online_ms: 20_000,
            single_online_cost_usd: 0.10,
            hybrid_total_ms: 12_000,
            hybrid_total_cost_usd: 0.04,
            local_tok_s: Some(45.0),
        });
        let win = auto_route("update 4 modules", &ctx);
        assert_eq!(win.rule, "auto:plan_execute");
        assert_eq!(win.mode, AutoMode::PlanExecute);
        assert_eq!(win.planner_model.as_deref(), Some("grok-4.7"));
        assert_eq!(win.executor_model.as_deref(), Some("local:qwen-coder"));

        // Hybrid estimate loses on latency -> falls back to auto:big_online.
        ctx.hybrid.as_mut().unwrap().hybrid_total_ms = 19_500;
        let lose = auto_route("update 4 modules", &ctx);
        assert_eq!(lose.rule, "auto:big_online");
        assert_eq!(lose.mode, AutoMode::Single);
        assert!(lose.planner_model.is_none());
    }

    #[test]
    fn winning_hybrid_chat_respects_code_sidecar_hold() {
        let mut ctx = base_ctx();
        ctx.big_or_multi_step = true;
        ctx.planned_steps = 4;
        ctx.hybrid = Some(HybridEstimate {
            planned_steps: 4,
            single_online_ms: 20_000,
            single_online_cost_usd: 0.10,
            hybrid_total_ms: 12_000,
            hybrid_total_cost_usd: 0.04,
            local_tok_s: Some(45.0),
        });
        let prompt = "update 4 modules";
        assert_eq!(auto_route(prompt, &ctx).mode, AutoMode::PlanExecute);

        ctx.code_holds_sidecar = true;
        let held = auto_route(prompt, &ctx);
        assert_eq!(held.rule, "auto:big_online");
        assert_eq!(held.mode, AutoMode::Single);
        assert!(!held.gpu_load_allowed);
        assert!(held.planner_model.is_none());
        assert!(held.executor_model.is_none());
        assert!(matches!(held.target, AutoTarget::Online { .. }));

        ctx.is_code = true;
        let owner = auto_route(prompt, &ctx);
        assert_eq!(owner.mode, AutoMode::PlanExecute);
        assert!(owner.gpu_load_allowed);
    }

    #[test]
    fn small_ask_picks_prepaid_openrouter_and_no_usage_guard_changes_route() {
        let mut unmetered = base_ctx();
        unmetered.usage = UsageSnapshot {
            metered_connection: false,
            plan_pool_remaining_pct: Some(100),
            openrouter_remaining_usd: Some(50.0),
        };
        let d1 = auto_route("quick definition", &unmetered);
        assert_eq!(d1.rule, "auto:small_fit");
        assert_eq!(
            d1.target,
            AutoTarget::Online {
                provider: "openrouter".into(),
                model: "openrouter/nvidia/nemotron:free".into()
            }
        );

        let mut metered_low = unmetered.clone();
        metered_low.usage = UsageSnapshot {
            metered_connection: true,
            plan_pool_remaining_pct: Some(2),
            openrouter_remaining_usd: Some(0.01),
        };
        let d2 = auto_route("quick definition", &metered_low);
        assert_eq!(d1.target, d2.target);
        assert_eq!(d1.effort, d2.effort);
        assert_eq!(d1.mode, d2.mode);
        assert_eq!(d1.rule, d2.rule);
        assert_eq!(d1.planner_model, d2.planner_model);
        assert_ne!(d1.usage, d2.usage);
    }

    #[test]
    fn chat_never_takes_code_sidecar_and_local_first_toggle_still_wins() {
        let mut ctx = base_ctx();
        ctx.connectivity = NetState::Offline;
        ctx.code_holds_sidecar = true;
        let chat_hold = auto_route("hello", &ctx);
        assert_eq!(chat_hold.rule, "chat:code_holds_local");
        assert!(!chat_hold.gpu_load_allowed);

        // Local first toggle wins on Code when not gaming.
        let mut lf = base_ctx();
        lf.is_code = true;
        lf.local_first = true;
        lf.big_or_multi_step = true;
        let d = auto_route("big refactor", &lf);
        assert_eq!(d.rule, "code:local_only");
        assert!(matches!(
            d.target,
            AutoTarget::Local {
                cpu_only: false,
                ..
            }
        ));
    }

    #[test]
    fn non_finite_candidates_and_toolless_code_routes_are_rejected() {
        let h = HybridEstimate {
            planned_steps: 5,
            single_online_ms: 1_000,
            single_online_cost_usd: f64::INFINITY,
            hybrid_total_ms: 500,
            hybrid_total_cost_usd: 0.01,
            local_tok_s: Some(f64::NAN),
        };
        assert!(!h.beats_single_online());

        let mut ctx = base_ctx();
        ctx.is_code = true;
        ctx.big_or_multi_step = true;
        ctx.code_holds_sidecar = true;
        ctx.online_candidates = vec![
            OnlineCandidate {
                provider: "or".into(),
                model: "bad-nan".into(),
                is_prepaid_or_plan: true,
                supports_tools: false,
                estimated_cost_usd: 0.0,
                quality_score: f64::NAN,
                effort: None,
            },
            online("xai", "grok-4.7", true, 0.0, 0.9),
        ];
        let d = auto_route("refactor workspace", &ctx);
        assert!(
            matches!(&d.target, AutoTarget::Online { model, .. } if model == "grok-4.7"),
            "{d:?}"
        );
        assert!(d.gpu_load_allowed);
    }

    #[test]
    fn weak_client_routes_to_paired_fleet_gpu_unless_unavailable() {
        let mut ctx = base_ctx();
        ctx.weak_client = true;
        ctx.fleet_gpu = Some(FleetGpuCandidate {
            hub_id: "hub-desk".into(),
            hub_name: "Desk".into(),
            tier: "T3".into(),
            model: "gemma-4-26b".into(),
        });
        let d = auto_route("explain tls", &ctx);
        assert_eq!(d.rule, "local:fleet_gpu");
        assert_eq!(
            d.target,
            AutoTarget::Local {
                model: "gemma-4-26b".into(),
                cpu_only: false,
            }
        );
        assert!(!d.gpu_load_allowed);

        ctx.weak_client = false;
        let d2 = auto_route("explain tls", &ctx);
        assert_ne!(d2.rule, "local:fleet_gpu");
    }
}
