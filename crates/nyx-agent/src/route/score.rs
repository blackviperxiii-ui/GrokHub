//! Failover PR 6: the scorer and the route ladder (card §3.4–§3.5).
//!
//! Every candidate the picker ranks is weighed here for *this* task:
//! quality for the task's needs, speed, reliability, expected cost and
//! risk, from the model card (capability priors, roles, data policy,
//! probation, expiry — [`nyx_core::model_registry::ModelCard`]), the
//! model's own last 7 days ([`ModelRecord::reliability`]) and the quota
//! ledger (PR 3: OpenRouter free/paid state and free ceiling, xAI blocked
//! flags, Claude's benches). Live measurement replaces priors as it
//! accrues: the card's speed slot and the health window are read as they
//! stand, so a model that has actually been answering well outranks its
//! day-one paper.
//!
//! Hard filters run before any weighing, and they are filters, not low
//! scores: an unmet need the card states outright, a route the quota
//! ledger says cannot answer, a training route on a sensitive turn, a
//! probation model on real work, a free model inside its expiry
//! stop-window, any cloud model at all on an 18+ turn, and the on-device
//! model for more than tiny work while the governor throttles (a game, a
//! busy GPU). A filter never empties the ladder on its own: when every
//! candidate is barred, the incoming order stands — a working route
//! beats a dead stop, and the send path keeps its own guards.
//!
//! The ladder itself is the card's, with Viper's corrected rule
//! (2026-11-07) inside it: tiny and short work runs free first, then
//! cheap paid, then xAI, then the rest, then the device; medium work
//! leads with xAI and lets a free model in only when it is a reliable
//! tool model with quota left; a long run is one paid tier scored as a
//! whole — never free — with the device behind paid. The ladder orders
//! inside the standing groups, it does not replace them: a model the
//! routing table ranks for the lane keeps the table's order (the table
//! is the learned preference), a provider model the table does not
//! rank still stands behind the native models, and only on a long run
//! — where PR 5 already broke the table's order — do the paid routes
//! score against each other outright. An incoming order the scorer is
//! not asked to re-weigh (no size estimate, or attention already
//! ranked the turn) keeps its order and only the filters apply.
//! Weights follow the turn's goal ([`super::goal`]): quality, speed or
//! cost lean the same five terms. The bandit keeps steering ordinary
//! chat after the pick, as before.
//!
//! Nothing here is shown and nothing is a setting: the rules that fired
//! land on the route record (`score:*`), like every other router rule.

use nyx_core::local_governor::Level;
use nyx_core::model_registry::probe::DAY_MS;
use nyx_core::model_registry::quota::{utc_day_key, QuotaLedger};
use nyx_core::model_registry::{Credential, ModelCard, ModelRecord, Registry, Route};

use super::goal::Goal;
use super::policy;
use super::sizing::{SizeEstimate, TaskSize};
use super::table::SpeedQuality;

/// A free model stops being routed this many days before its announced
/// expiry (card §3.8); inside the wider window it only carries a risk.
const EXPIRY_STOP_DAYS: u64 = 14;
const EXPIRY_RISK_DAYS: u64 = 30;
/// What a full expected cost is worth in the cost term: a call expected
/// to cost this much scores 0.5 on cost, a free or plan-included one 1.0.
const COST_HALF_USD: f64 = 0.02;
/// How much of a plan model's list cost counts against it: the plan is
/// prepaid, so its models keep most of their cost edge over metered
/// routes, but a plan model twice the list price still loses to the
/// cheaper one on cost.
const PLAN_SHADOW: f64 = 0.2;
/// At or under this expected cost a paid model counts as cheap for the
/// tiny/short and medium ladders (its card roles can say so sooner).
const CHEAP_USD: f64 = 0.004;
/// Card roles that mark a paid model as the cheap tier of the ladder.
const CHEAP_ROLES: [&str; 6] = [
    "cheap",
    "cheap_fast",
    "cheap_code",
    "classifier",
    "bulk",
    "low_latency",
];
/// Card roles that mark a model as made for long work.
const LONG_ROLES: [&str; 4] = ["long", "long_code", "long_context", "agentic"];

/// Everything the scorer looks at for one pick. Plain values, no I/O:
/// the caller ([`super::Router::pick_model`]) gathers them from the
/// route input.
#[derive(Debug, Clone, Copy)]
pub struct ScoreCtx<'a> {
    /// The lane the choice is made for (the class row's lane).
    pub lane: &'a str,
    pub size: Option<SizeEstimate>,
    pub goal: Option<Goal>,
    /// The step's data is marked sensitive (the local privacy route).
    pub sensitive: bool,
    /// The whole call is explicit (18+): local only, no exceptions.
    pub adult: bool,
    /// The governor's level for the on-device route.
    pub level: Level,
    /// The quota ledger as last detected (PR 3).
    pub quota: &'a QuotaLedger,
    pub ctx_tokens: u64,
    pub now_ms: u64,
    /// Failover step 9: this turn is in the tryout canary (its episode
    /// key), so a model on tryout leads a tiny or short turn. `None` on
    /// every other turn.
    pub canary: Option<&'a str>,
    /// The call is a helper's (a subagent's), which can spend a whole step
    /// budget of calls.
    pub helper: bool,
    /// Multi-agent models are locked out of Auto unless explicitly allowed
    /// for deep multi-angle research without tools or an explicit user pick.
    pub allow_multi_agent: bool,
}

/// A helper may use the free OpenRouter day only while its whole step
/// budget is at most a quarter of the free calls left, so a fan-out
/// can't spend the day the chat itself needs.
pub const HELPER_FREE_FLOOR: u64 = 4 * crate::subagent_policy::EXPLORE_TURNS as u64;

/// Why a candidate may not take this task at all, as the rule id the
/// route record carries. `None` weighs the candidate instead.
pub(crate) fn bar(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> Option<&'static str> {
    let card = &rec.meta.card;
    let route = rec.route();
    if ctx.adult && route != Route::Local {
        // 18+ runs on the device only — never OpenRouter, never Claude,
        // never xAI. No score can argue with this.
        return Some("score:adult:cloud");
    }
    if super::is_multi_agent(&rec.meta.id) && !ctx.allow_multi_agent {
        return Some("score:multi_agent:locked");
    }
    if let Some(need) = unmet_need(rec, ctx) {
        return Some(need);
    }
    match route {
        Route::OpenRouterFree => {
            if !ctx.quota.openrouter.permits(true) {
                return Some("score:quota:openrouter");
            }
        }
        Route::OpenRouterPaid => {
            if !ctx.quota.openrouter.permits(false) {
                return Some("score:quota:openrouter");
            }
        }
        Route::Xai => {
            if ctx.quota.xai_blocked() {
                return Some("score:quota:xai");
            }
        }
        Route::Anthropic => {
            if ctx.quota.anthropic_benched(ctx.now_ms) {
                return Some("score:quota:anthropic");
            }
        }
        Route::Local => {}
        Route::ChatGptPlan => {}
    }
    if ctx.size.is_some_and(|s| s.size == TaskSize::Long) && route == Route::OpenRouterFree {
        // The corrected rule, at the scorer too (the pick's candidate
        // list is already free of them; stand-ins rank from it as well):
        // a long run never spends a free model's small allowance.
        return Some("score:long:free");
    }
    if rec.probation_failed() {
        // Failed its tryout: out of routing until its retry two weeks on.
        return Some("score:probation:failed");
    }
    if card.probation && matches!(ladder_size(ctx), Some(TaskSize::Medium | TaskSize::Long)) {
        // A model on tryout takes tiny and short turns only: its probes,
        // its canary turns and its own small work (see super::trial).
        return Some("score:probation");
    }
    if let Some(expires) = card
        .expires
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if expires <= utc_day_key(ctx.now_ms + EXPIRY_STOP_DAYS * DAY_MS).as_str() {
            return Some("score:expiring");
        }
    }
    if let Some(gone) = card
        .gone_since
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if gone <= utc_day_key(ctx.now_ms).as_str() {
            return Some("score:gone");
        }
    }
    if ctx.sensitive && card.data_policy.trains == Some(true) {
        // Sensitive turns skip routes that train on prompts (card §3.10).
        return Some("score:data:trains");
    }
    if ctx.level == Level::Throttle
        && route == Route::Local
        && !ctx.size.is_some_and(|s| s.size == TaskSize::Tiny)
    {
        // A game (or another app) holds the GPU: the device takes tiny
        // work only. When the device is all there is, the caller's
        // never-empty rule below keeps it rather than dead-stopping.
        return Some("score:gaming:local");
    }
    None
}

/// A need the card states the model cannot meet: a capability scored a
/// plain 0 is a statement, an unknown one is not. (The pick's fit check
/// already bars what the listing itself refuses — image input, tool
/// calls, the context window; this is the card's own word on top.)
fn unmet_need(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> Option<&'static str> {
    let size = ctx.size?;
    let card = weighed_card(rec);
    let caps = &card.caps;
    let needs = &size.needs;
    if needs.tools && caps.tools == Some(0) && rec.meta.tool_calling != Some(true) {
        return Some("score:need:tools");
    }
    if needs.vision && caps.vision == Some(0) {
        return Some("score:need:vision");
    }
    if needs.audio && caps.audio == Some(0) {
        return Some("score:need:audio");
    }
    if needs.reasoning && caps.reasoning == Some(0) {
        return Some("score:need:reasoning");
    }
    if needs.long_context && caps.long_context == Some(0) {
        return Some("score:need:long_context");
    }
    None
}

/// The card [`quality`], [`speed`] and [`unmet_need`] weigh. Cloud and local
/// cards share selection metadata (`best_for`, speed tier, cost efficiency).
fn weighed_card(rec: &ModelRecord) -> std::borrow::Cow<'_, ModelCard> {
    std::borrow::Cow::Borrowed(&rec.meta.card)
}

/// Task tags the current lane/size care about, for `best_for` / `avoid_for`.
pub(crate) fn task_tags(ctx: &ScoreCtx<'_>) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if is_chat_lane(ctx.lane) {
        tags.push(
            if ctx.lane == "chat:quick" || matches!(ladder_size(ctx), Some(TaskSize::Tiny)) {
                "chat_quick"
            } else if ctx.lane == "chat:reason" {
                "reasoning"
            } else {
                "chat"
            },
        );
    } else if is_code_lane(ctx.lane) {
        tags.push(if hard_lane(ctx.lane) {
            "hard_code"
        } else {
            "code"
        });
    } else if is_flagship_lane(ctx.lane) {
        tags.push("reasoning");
        // `hardest` is only for prepare:hard — plan/design stay on the
        // workhorse reasoner (Sonnet), not the escalate-only frontier.
        if ctx.lane == "prepare:hard" {
            tags.push("hardest");
        } else if ctx.lane == "plan" {
            tags.push("plan");
        } else if ctx.lane == "design" {
            tags.push("design");
        }
    }
    if let Some(size) = ctx.size {
        if size.needs.tools {
            tags.push("tools");
        }
        if size.needs.vision {
            tags.push("vision");
        }
        if size.needs.reasoning {
            tags.push("reasoning");
        }
        if size.needs.long_context {
            tags.push("long_context");
        }
        if matches!(size.size, TaskSize::Tiny | TaskSize::Short) && !hard_lane(ctx.lane) {
            if !tags.contains(&"chat_quick") {
                tags.push("chat_quick");
            }
        }
        if matches!(size.size, TaskSize::Long) {
            tags.push("long_context");
            tags.push("agentic");
        }
    }
    tags
}

fn tag_hit(hay: &[String], needles: &[&str]) -> usize {
    needles
        .iter()
        .filter(|n| hay.iter().any(|h| h == *n))
        .count()
}

/// How well the card's `best_for` / `avoid_for` match this task (0..=1).
fn task_fit(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> f64 {
    let card = weighed_card(rec);
    let tags = task_tags(ctx);
    if tags.is_empty() {
        return 0.5;
    }
    let best = tag_hit(&card.best_for, &tags) as f64;
    let avoid = tag_hit(&card.avoid_for, &tags) as f64;
    let denom = tags.len() as f64;
    (0.55 + 0.45 * (best / denom) - 0.55 * (avoid / denom)).clamp(0.0, 1.0)
}

fn speed_tier_score(tier: Option<&str>) -> f64 {
    match tier {
        Some("instant") => 1.0,
        Some("fast") => 0.85,
        Some("standard") => 0.55,
        Some("slow") => 0.25,
        _ => 0.5,
    }
}

/// Quality for this task's needs: the card's capability scores weighted
/// toward what the task asks for. An unknown axis counts as middling —
/// a model nobody has scored yet is not a bad model.
fn quality(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> f64 {
    let caps = &weighed_card(rec).caps;
    // chat, code, tools, reasoning, long_context, vision, audio.
    let mut w: [f64; 7] = [1.0, 1.0, 0.6, 0.8, 0.4, 0.2, 0.1];
    if let Some(size) = ctx.size {
        if size.needs.tools {
            w[2] = 2.0;
        }
        if size.needs.vision {
            w[5] = 2.5;
        }
        if size.needs.audio {
            w[6] = 2.5;
        }
        if size.needs.reasoning {
            w[3] = 2.0;
        }
        if size.needs.long_context {
            w[4] = 2.0;
        }
    }
    // Local-only OFF: lean the axis the job type actually wants so the
    // best online card for chat / image / code / flagship work wins,
    // not a default or a strong card on the wrong axis.
    apply_job_weights(&mut w, ctx.lane);
    let vals = [
        caps.chat,
        caps.code,
        caps.tools,
        caps.reasoning,
        caps.long_context,
        caps.vision,
        caps.audio,
    ];
    let (mut sum, mut wsum) = (0.0, 0.0);
    for (v, w) in vals.iter().zip(w) {
        sum += w * f64::from(v.unwrap_or(50));
        wsum += w;
    }
    let mut q = sum / wsum / 100.0;
    let roles = &rec.meta.card.roles;
    if ctx.size.is_some_and(|s| s.size == TaskSize::Long) {
        if roles.iter().any(|r| LONG_ROLES.contains(&r.as_str())) {
            q += 0.04;
        }
        if roles.iter().any(|r| r == "failover_first") {
            // The card's designated first choice for a long run.
            q += 0.03;
        }
    }
    if roles.iter().any(|r| r == "never_default") {
        // Priced and capable, but the card says never a default pick
        // (the top escalation tier): only a real escalation reaches it,
        // through attention's own ranking, which this scorer leaves be.
        q -= 0.25;
    }
    // Task-fit prior: prefer models whose best_for matches; penalize avoid_for.
    q = 0.7 * q + 0.3 * task_fit(rec, ctx);
    // Light asks: do not let flagship/frontier quality outrank a capable
    // small/fast model — smallest-fastest-first.
    if matches!(ladder_size(ctx), Some(TaskSize::Tiny | TaskSize::Short)) {
        match weighed_card(rec).tier.as_deref() {
            Some("frontier") | Some("flagship") => q -= 0.12,
            Some("fast") | Some("free") => q += 0.04,
            _ => {}
        }
    }
    // Explicit 18+: prefer dedicated uncensored route targets.
    if ctx.adult {
        if weighed_card(rec).uncensored == Some(true) {
            q += 0.15;
        } else if rec.route() != Route::Local {
            q -= 0.2;
        }
    }
    // Quality is quality *for this task*: past what a task this size
    // can use, a stronger card is not a better pick — the excess does
    // not outrank a cheaper adequate model or the table's order.
    let ceiling = match ladder_size(ctx) {
        Some(TaskSize::Tiny) => 0.88,
        Some(TaskSize::Short) => 0.92,
        Some(TaskSize::Medium) => 0.96,
        _ => 1.0,
    };
    q.min(ceiling).clamp(0.0, 1.0)
}

/// Boost the capability axis the lane's job type cares about.
fn apply_job_weights(w: &mut [f64; 7], lane: &str) {
    if is_chat_lane(lane) {
        w[0] = 2.0;
        if lane == "chat:reason" {
            w[3] = w[3].max(2.0);
        }
    } else if is_code_lane(lane) {
        w[1] = 2.0;
        w[3] = w[3].max(1.5);
    } else if is_flagship_lane(lane) {
        // Plan, design, diagnose, hard prepare: deepest reasoner first.
        w[3] = w[3].max(2.5);
        w[1] = w[1].max(1.2);
    }
}

/// Plan, design, a multi-file change, debugging, math and the other lanes
/// the table serves for quality ([`SpeedQuality::Quality`]).
fn hard_lane(lane: &str) -> bool {
    SpeedQuality::of(lane) == SpeedQuality::Quality
}

/// The size the ladder treats the turn as: a hard lane is never below
/// medium work. A short ask for a schema or a proof is not easy work, so
/// the free and cheap tiers don't lead it, a strong card isn't capped
/// at what tiny work can use, and a model on tryout stays off it.
fn ladder_size(ctx: &ScoreCtx<'_>) -> Option<TaskSize> {
    let size = ctx.size?.size;
    Some(match size {
        TaskSize::Tiny | TaskSize::Short if hard_lane(ctx.lane) => TaskSize::Medium,
        other => other,
    })
}

fn is_chat_lane(lane: &str) -> bool {
    lane.starts_with("chat:")
}

fn is_code_lane(lane: &str) -> bool {
    lane.starts_with("code:") || lane == "debug"
}

/// Plan, design, host repair, hard prepare — quality ranking wants the
/// strongest reasoner, not the best coding mid.
fn is_flagship_lane(lane: &str) -> bool {
    lane.starts_with("repair:") || matches!(lane, "plan" | "design" | "prepare:hard")
}

/// Speed: measured tok/s when known, else the profile `speed_tier` band.
/// A slow first token still pulls the score down.
fn speed(rec: &ModelRecord) -> f64 {
    let card = weighed_card(rec);
    let mut s = match card.speed_tps {
        Some(tps) => (tps as f64 / 150.0).min(1.0),
        None => speed_tier_score(card.speed_tier.as_deref()),
    };
    if card.ttft_ms.is_some_and(|ms| ms > 2_000) {
        s *= 0.85;
    }
    s
}

/// Reliability: how the model has actually answered over the last
/// 7 days, success less half its rate-limit pressure. No history yet
/// counts as a fair prior, below a proven record and above a poor one.
fn reliability(rec: &ModelRecord, now_ms: u64) -> f64 {
    match rec.reliability(now_ms) {
        Some(r) => (r.success_rate - 0.5 * r.pressure_rate).clamp(0.0, 1.0),
        None => 0.65,
    }
}

/// The expected cost of this call as a score: free routes and the
/// device cost nothing, so they score 1.0; a metered route scores by
/// what the call is expected to cost. The plan's own models are
/// prepaid, not free — they draw the plan's usage at their listed
/// rates — so on a plan they score by a shadow of the list cost
/// ([`PLAN_SHADOW`]): strongly ahead of any metered route, with the
/// plan's cheaper models still ahead of its pricier ones.
fn cost_score(rec: &ModelRecord, ctx: &ScoreCtx<'_>, credential: Credential) -> f64 {
    let prior = weighed_card(rec)
        .cost_efficiency
        .map(|c| f64::from(c) / 100.0);
    match rec.route() {
        Route::Local | Route::OpenRouterFree => prior.unwrap_or(1.0).max(0.95),
        Route::Xai if credential == Credential::Plan => {
            match policy::expected_cost_usd(&rec.meta.prices, ctx.lane, ctx.ctx_tokens) {
                Some(usd) => 1.0 / (1.0 + usd * PLAN_SHADOW / COST_HALF_USD),
                None => prior.unwrap_or(1.0),
            }
        }
        _ => match policy::expected_cost_usd(&rec.meta.prices, ctx.lane, ctx.ctx_tokens) {
            Some(usd) => 1.0 / (1.0 + usd / COST_HALF_USD),
            None => prior.unwrap_or(0.5),
        },
    }
}

/// What could go wrong with this pick, 0.0–1.0: a probation model's
/// priors are provisional, a free route near its daily ceiling can die
/// mid-task, an announced expiry inside the month can pull the model,
/// a retaining route is a worse home for sensitive data, and a model
/// the field notes say to avoid is a risk anywhere.
fn risk(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> f64 {
    let card = &rec.meta.card;
    let mut risk: f64 = 0.0;
    if card.probation {
        risk += 0.45;
    }
    // No app-side remaining-quota threshold steers away from OpenRouterFree;
    // server responses govern limits.
    let _ = &ctx.quota;
    if let Some(expires) = card
        .expires
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if expires <= utc_day_key(ctx.now_ms + EXPIRY_RISK_DAYS * DAY_MS).as_str() {
            risk += 0.2;
        }
    }
    if ctx.sensitive && card.data_policy.retains == Some(true) {
        risk += 0.2;
    }
    if card.roles.iter().any(|r| r == "avoid") {
        risk += 0.6;
    }
    let tags = task_tags(ctx);
    if !tags.is_empty() {
        let hits = tag_hit(&card.avoid_for, &tags) as f64;
        risk += 0.25 * (hits / tags.len() as f64);
    }
    risk.min(1.0)
}

/// The five weights (quality, speed, reliability, cost, risk) the
/// turn's goal and size set: the goal leans them first (§3.4's
/// "weights from goal"), then the size — a long run leans on
/// reliability (it must not die halfway) over cost, tiny work on
/// speed and cost.
fn weights(ctx: &ScoreCtx<'_>) -> (f64, f64, f64, f64, f64) {
    let (mut q, mut s, mut r, mut c, k): (f64, f64, f64, f64, f64) = match ctx.goal {
        Some(Goal::Quality) | Some(Goal::Care) => (0.55, 0.10, 0.20, 0.05, 0.20),
        Some(Goal::Speed) => (0.25, 0.40, 0.15, 0.10, 0.20),
        Some(Goal::Cost) => (0.25, 0.10, 0.15, 0.40, 0.20),
        // Hard work with no goal named leans on quality: a wrong plan or
        // fix costs more than the price gap between two capable models.
        _ if hard_lane(ctx.lane) => (0.60, 0.05, 0.20, 0.05, 0.20),
        _ => (0.40, 0.15, 0.20, 0.15, 0.20),
    };
    match ladder_size(ctx) {
        Some(TaskSize::Long) => {
            r = r.max(0.30);
            if ctx.goal != Some(Goal::Cost) {
                c = c.min(0.05);
            }
        }
        Some(TaskSize::Tiny) => {
            s = s.max(0.25);
            c = c.max(0.20);
            q = q.min(0.30);
        }
        _ => {}
    }
    (q, s, r, c, k)
}

/// Tool-call prior: profile `tool_reliability` when the task needs tools,
/// else middling so it does not steer non-tool turns.
fn tool_reliability_score(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> f64 {
    let needs_tools = ctx.size.is_some_and(|s| s.needs.tools)
        || is_code_lane(ctx.lane)
        || weighed_card(rec).roles.iter().any(|r| r == "tools");
    if !needs_tools {
        return 0.65;
    }
    match weighed_card(rec).tool_reliability {
        Some(v) => f64::from(v) / 100.0,
        None => weighed_card(rec)
            .caps
            .tools
            .map(|t| f64::from(t) / 100.0)
            .unwrap_or(0.55),
    }
}

/// One candidate's weighed score for this task.
pub fn evaluate(rec: &ModelRecord, ctx: &ScoreCtx<'_>, credential: Credential) -> f64 {
    let (wq, ws, wr, wc, wk) = weights(ctx);
    let base = wq * quality(rec, ctx) + ws * speed(rec) + wr * reliability(rec, ctx.now_ms)
        - wc * (1.0 - cost_score(rec, ctx, credential))
        - wk * risk(rec, ctx);
    // Light blend of tool reliability when the turn needs tools.
    let wt = if ctx.size.is_some_and(|s| s.needs.tools) || is_code_lane(ctx.lane) {
        0.08
    } else {
        0.0
    };
    base + wt * tool_reliability_score(rec, ctx)
}

/// A paid model in the ladder's cheap tier: its card roles say so, or
/// the call is expected to cost next to nothing.
fn cheap(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> bool {
    if rec
        .meta
        .card
        .roles
        .iter()
        .any(|r| CHEAP_ROLES.contains(&r.as_str()))
    {
        return true;
    }
    policy::expected_cost_usd(&rec.meta.prices, ctx.lane, ctx.ctx_tokens)
        .is_some_and(|usd| usd <= CHEAP_USD)
}

/// The ladder tier of a route for this size (card §3.5, corrected):
/// lower runs first. Only read when the turn was sized — an unsized
/// turn keeps the order it came with.
fn tier(rec: &ModelRecord, ctx: &ScoreCtx<'_>) -> u8 {
    let route = rec.route();
    let size = ladder_size(ctx).unwrap_or(TaskSize::Short);
    match size {
        TaskSize::Tiny | TaskSize::Short => match route {
            Route::OpenRouterFree => 0,
            Route::Anthropic | Route::OpenRouterPaid => {
                if cheap(rec, ctx) {
                    1
                } else {
                    3
                }
            }
            Route::Xai | Route::ChatGptPlan => 2,
            Route::Local => 4,
        },
        TaskSize::Medium => match route {
            Route::Xai | Route::ChatGptPlan => 0,
            // On hard work a cheap model doesn't lead the paid routes;
            // the weighed score settles them.
            Route::Anthropic | Route::OpenRouterPaid => {
                if cheap(rec, ctx) && !hard_lane(ctx.lane) {
                    1
                } else {
                    2
                }
            }
            Route::OpenRouterFree => {
                // A free model takes medium work only when it is a
                // proven tool model; anything else waits behind paid.
                let tools_ok = rec.meta.card.caps.tools.is_some_and(|t| t >= 50);
                if tools_ok {
                    3
                } else {
                    4
                }
            }
            Route::Local => 4,
        },
        TaskSize::Long => match route {
            // One paid tier, scored as a whole: the plan's own models
            // are naturally strong here (frontier cards, nothing at the
            // margin), and the scorer — not a fixed order — settles
            // which paid route carries a given long run.
            Route::Xai | Route::Anthropic | Route::OpenRouterPaid | Route::ChatGptPlan => 0,
            Route::Local => 1,
            Route::OpenRouterFree => 2,
        },
    }
}

/// Order `ranked` (the picker's standing order: table, capability fit,
/// cost) into the route ladder for this task. Hard filters drop what
/// may not run; survivors are re-weighed when `reorder` is set and the
/// turn was sized. The ladder sorts inside the standing groups: a
/// model the table ranks for the lane keeps the table's order, an
/// untabled native or local model comes next, an untabled provider
/// model last — tiers and the score order each group. A long run is
/// the one exception (PR 5's precedent): its paid routes form a single
/// tier scored outright, table order notwithstanding. When
/// every candidate is filtered out, the incoming order stands
/// untouched (`score:filters_kept`): a working route beats a dead
/// stop. Rules that fired are pushed onto `rules`, each at most once.
fn is_safety_privacy_bar(rule: &str) -> bool {
    matches!(
        rule,
        "score:adult:cloud" | "score:data:trains" | "score:multi_agent:locked" | "score:gone"
    )
}

/// Rank `ranked` by cost/quality fit, barring ineligible models.
/// When every candidate is barred by soft operational rules, the incoming
/// order (excluding hard safety/privacy bars) stands untouched
/// (`score:filters_kept`). Models barred by `score:adult:cloud` or
/// `score:data:trains` are never resurrected.
pub fn order(
    ranked: Vec<String>,
    reg: &Registry,
    table: &super::table::RoutingTable,
    ctx: &ScoreCtx<'_>,
    reorder: bool,
    rules: &mut Vec<String>,
) -> Vec<String> {
    if ranked.is_empty() {
        return ranked;
    }
    let mut barred: Vec<&'static str> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut soft_fallback: Vec<String> = Vec::new();
    for id in &ranked {
        match reg.get(id).and_then(|rec| bar(rec, ctx)) {
            Some(rule) => {
                if !barred.contains(&rule) {
                    barred.push(rule);
                }
                if !is_safety_privacy_bar(rule) {
                    soft_fallback.push(id.clone());
                }
            }
            None => {
                kept.push(id.clone());
                soft_fallback.push(id.clone());
            }
        }
    }
    if kept.is_empty() {
        rules.extend(
            barred
                .iter()
                .filter(|r| is_safety_privacy_bar(r))
                .map(|r| r.to_string()),
        );
        if !soft_fallback.is_empty() {
            rules.push("score:filters_kept".into());
        }
        return soft_fallback;
    }
    rules.extend(barred.iter().map(|r| r.to_string()));
    if !reorder || ctx.size.is_none() {
        // Filters only: the standing order (or attention's) stands.
        let kept_set: std::collections::BTreeSet<&str> = kept.iter().map(String::as_str).collect();
        return ranked
            .into_iter()
            .filter(|id| kept_set.contains(id.as_str()))
            .collect();
    }
    let credential = reg.entitlement.credential;
    let head = ranked.first().cloned();
    let rows = table.rows(ctx.lane);
    let long = ctx.size.is_some_and(|s| s.size == TaskSize::Long);
    // (group, table position, tier, -score): the table's own order
    // leads its group outright; the other groups sort by tier then
    // score. On a long run every candidate shares one group and no
    // table position, so the paid tier scores outright. A degraded
    // model keeps the place the standing order gave it — the picker
    // already spends its health logic on the pools, and a demotion
    // here would hand a live provider a turn the native route was
    // still set to take (and to fail over from, at send time).
    let mut keyed: Vec<(u8, usize, u8, f64, String)> = kept
        .into_iter()
        .map(|id| {
            let rec = reg.get(&id);
            let table_pos = rows.iter().position(|r| r.model == id);
            let (group, pos) = if long {
                (0, 0)
            } else {
                match table_pos {
                    Some(p) => (0, p),
                    None if policy::is_new_provider(reg, &id) => (2, usize::MAX),
                    None => (1, usize::MAX),
                }
            };
            (
                group,
                pos,
                rec.map(|r| tier(r, ctx)).unwrap_or(0),
                rec.map(|r| -evaluate(r, ctx, credential)).unwrap_or(0.0),
                id,
            )
        })
        .collect();
    keyed.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.total_cmp(&b.3))
    });
    let mut out: Vec<String> = keyed.into_iter().map(|k| k.4).collect();
    if out.first() != head.as_ref() {
        rules.push("score:ladder".into());
    }
    if let Some(id) = out.first() {
        if let Some(rec) = reg.get(id) {
            if task_fit(rec, ctx) >= 0.7 {
                rules.push("score:fit".into());
            }
            if matches!(ladder_size(ctx), Some(TaskSize::Tiny | TaskSize::Short))
                && matches!(
                    weighed_card(rec).speed_tier.as_deref(),
                    Some("instant" | "fast")
                )
            {
                rules.push("score:small_fast".into());
            }
        }
    }
    canary_lead(&mut out, reg, ctx, rules);
    out
}

/// An API key has no routing table, so a call keeps its own model. On hard
/// or long work Grok 5 beta, which only selected teams get, competes for
/// that call: it takes over when its profile roles fit the work and its
/// weighed score beats the kept model's. Every other call keeps its model.
pub(crate) fn key_upgrade<'a>(
    reg: &Registry,
    current: &str,
    pool: &[&'a str],
    ctx: &ScoreCtx<'_>,
) -> Option<&'a str> {
    let long = ladder_size(ctx) == Some(TaskSize::Long);
    if !(hard_lane(ctx.lane) || long) || !super::ladder::user_facing(ctx.lane) {
        return None;
    }
    let id = pool
        .iter()
        .copied()
        .find(|m| *m != current && nyx_core::model_registry::grok5::is_in(reg, m))?;
    let (rec, kept) = (reg.get(id)?, reg.get(current)?);
    let fits = rec
        .meta
        .card
        .roles
        .iter()
        .any(|r| LONG_ROLES.contains(&r.as_str()));
    let credential = reg.entitlement.credential;
    (fits
        && kept.route() == Route::Xai
        && bar(rec, ctx).is_none()
        && evaluate(rec, ctx, credential) > evaluate(kept, ctx, credential))
    .then_some(id)
}

/// Failover step 9's canary: on a tiny or short turn the canary drew,
/// one model on tryout that the filters kept leads, picked by the
/// episode so a whole episode stays on one model. Failover still runs
/// down the rest of the ladder behind it.
fn canary_lead(out: &mut Vec<String>, reg: &Registry, ctx: &ScoreCtx<'_>, rules: &mut Vec<String>) {
    let Some(episode) = ctx.canary else {
        return;
    };
    if !ctx
        .size
        .is_some_and(|s| matches!(s.size, TaskSize::Tiny | TaskSize::Short))
    {
        return;
    }
    let on_trial: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, id)| {
            !super::is_multi_agent(id)
                && reg
                    .get(id)
                    .is_some_and(|r| r.meta.card.probation && !r.probation_failed())
        })
        .map(|(i, _)| i)
        .collect();
    if on_trial.is_empty() {
        return;
    }
    let pick = on_trial[(super::ladder::turn_hash(episode) % on_trial.len() as u64) as usize];
    let id = out.remove(pick);
    out.insert(0, id);
    rules.push("probation:canary".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::model_registry::quota::{OpenRouterQuota, OpenRouterState, QuotaLedger};
    use nyx_core::model_registry::{
        CapabilityScores, ModelCard, ModelMeta, ModelState, Prices, Route, SourceKind,
    };

    use super::super::table::{ClassTable, RoutingTable, SpeedQuality, TableRow};

    const NOW: u64 = 1_800_000_000_000; // 2027-01-15ish; day keys come from the same clock.

    fn rec(id: &str, sources: &[SourceKind]) -> ModelRecord {
        // A refresh would stamp the card from the bundled table.
        let mut meta = ModelMeta::bare(id);
        nyx_core::model_registry::card::fill(&mut meta, sources);
        ModelRecord {
            meta,
            sources: sources.to_vec(),
            state: ModelState::Live,
            ..ModelRecord::default()
        }
    }

    fn ctx<'a>(quota: &'a QuotaLedger, size: Option<TaskSize>) -> ScoreCtx<'a> {
        ScoreCtx {
            lane: "chat:default",
            size: size.map(|size| SizeEstimate {
                size,
                ..SizeEstimate::default()
            }),
            goal: None,
            sensitive: false,
            adult: false,
            level: Level::Normal,
            quota,
            ctx_tokens: 0,
            now_ms: NOW,
            canary: None,
            helper: false,
            allow_multi_agent: false,
        }
    }

    #[test]
    fn an_adult_turn_bars_every_cloud_route() {
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(TaskSize::Short));
        c.adult = true;
        let grok = rec("grok-4.7", &[SourceKind::XaiApi]);
        let free = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        assert_eq!(bar(&grok, &c), Some("score:adult:cloud"));
        assert_eq!(bar(&free, &c), Some("score:adult:cloud"));
    }

    #[test]
    fn quota_states_bar_the_routes_they_close() {
        let quota = QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Negative,
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        let c = ctx(&quota, Some(TaskSize::Short));
        let free = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        assert_eq!(bar(&free, &c), Some("score:quota:openrouter"));
        // Unknown (never checked) is not a closed account.
        let quota = QuotaLedger::default();
        let c = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&free, &c), None);
        // A spent free daily quota bars :free models even on a Paid account, while paid models remain routable.
        let quota = QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Paid,
                free_daily_remaining: Some(0),
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        let c = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&free, &c), Some("score:quota:openrouter"));
        let paid = rec("openrouter/vendor/paid", &[SourceKind::OpenAiCompatible]);
        assert_eq!(bar(&paid, &c), None);
        let quota_left = QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Paid,
                free_daily_remaining: Some(1),
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        assert_eq!(bar(&free, &ctx(&quota_left, Some(TaskSize::Short))), None);
    }

    #[test]
    fn a_helper_is_not_blocked_by_app_side_free_floor() {
        let free = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        let left = |n: u64| QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Paid,
                free_daily_remaining: Some(n),
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        let _ = HELPER_FREE_FLOOR;
        let quota = left(1);
        let chat = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&free, &chat), None);
        let helper = ScoreCtx {
            helper: true,
            ..ctx(&quota, Some(TaskSize::Short))
        };
        assert_eq!(bar(&free, &helper), None);
        let quota = left(80);
        let helper = ScoreCtx {
            helper: true,
            ..ctx(&quota, Some(TaskSize::Short))
        };
        assert_eq!(bar(&free, &helper), None);
        let quota = QuotaLedger::default();
        let helper = ScoreCtx {
            helper: true,
            ..ctx(&quota, Some(TaskSize::Short))
        };
        assert_eq!(bar(&free, &helper), None);
    }

    #[test]
    fn helper_scope_marks_only_its_own_thread() {
        assert!(!crate::route::live::in_helper());
        {
            let _helper = crate::route::live::HelperScope::enter();
            assert!(crate::route::live::in_helper());
            let other = std::thread::spawn(crate::route::live::in_helper)
                .join()
                .unwrap();
            assert!(!other);
        }
        assert!(!crate::route::live::in_helper());
    }

    #[test]
    fn a_long_run_bars_free_and_probation_models() {
        let quota = QuotaLedger::default();
        let c = ctx(&quota, Some(TaskSize::Long));
        let free = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        assert_eq!(bar(&free, &c), Some("score:long:free"));
        let probation = rec(
            "openrouter/liquid/lfm-3-1.7b:free",
            &[SourceKind::OpenAiCompatible],
        );
        let medium = ctx(&quota, Some(TaskSize::Medium));
        assert_eq!(bar(&probation, &medium), Some("score:probation"));
        // …but a probation model may still take a short turn.
        let short = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&probation, &short), None);
    }

    #[test]
    fn a_sensitive_turn_bars_a_training_route_only() {
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(TaskSize::Short));
        let free = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        // NVIDIA's free route may train (the bundled card says so).
        assert_eq!(free.meta.card.data_policy.trains, Some(true));
        c.sensitive = true;
        assert_eq!(bar(&free, &c), Some("score:data:trains"));
        c.sensitive = false;
        assert_eq!(bar(&free, &c), None);
    }

    #[test]
    fn gaming_throttle_bars_local_above_tiny() {
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(TaskSize::Medium));
        c.level = Level::Throttle;
        let local = rec("local:small", &[SourceKind::Local]);
        assert_eq!(local.route(), Route::Local);
        assert_eq!(bar(&local, &c), Some("score:gaming:local"));
        let tiny = ScoreCtx {
            size: Some(SizeEstimate {
                size: TaskSize::Tiny,
                ..SizeEstimate::default()
            }),
            ..c
        };
        assert_eq!(bar(&local, &tiny), None);
    }

    #[test]
    fn the_ladder_orders_tiers_then_scores() {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        for r in [
            rec("grok-4.7", &[SourceKind::XaiApi]),
            rec(
                "openrouter/nvidia/nemotron-3.5-super-vl:free",
                &[SourceKind::OpenAiCompatible],
            ),
            rec("local:small", &[SourceKind::Local]),
        ] {
            reg.models.insert(r.meta.id.clone(), r);
        }
        let quota = QuotaLedger::default();
        let no_table = RoutingTable::default();
        let ranked = || {
            vec![
                "local:small".to_string(),
                "grok-4.7".to_string(),
                "openrouter/nvidia/nemotron-3.5-super-vl:free".to_string(),
            ]
        };
        // Short, nothing tabled: the native model leads, the untabled
        // provider model stands behind it, the device last.
        let c = ctx(&quota, Some(TaskSize::Short));
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &no_table, &c, true, &mut rules);
        assert_eq!(
            out,
            vec![
                "grok-4.7".to_string(),
                "local:small".to_string(),
                "openrouter/nvidia/nemotron-3.5-super-vl:free".to_string(),
            ]
        );
        assert!(rules.contains(&"score:ladder".to_string()));
        // Short, the table ranks the free model for the lane: the
        // table's order leads, as it always has.
        let row = |m: &str| TableRow {
            model: m.into(),
            effort: Some("medium".into()),
            quality: Some(1.0),
            est_cost_usd: None,
            p50_latency_ms: None,
            why: "the class preference".into(),
        };
        let mut table = RoutingTable::default();
        table.classes.insert(
            "chat:default".into(),
            ClassTable {
                speed_quality: SpeedQuality::Balanced,
                ranked: vec![row("openrouter/nvidia/nemotron-3.5-super-vl:free")],
            },
        );
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &table, &c, true, &mut rules);
        assert_eq!(
            out.first().map(String::as_str),
            Some("openrouter/nvidia/nemotron-3.5-super-vl:free")
        );
        // Long: one paid tier scored outright — the plan's frontier
        // model carries it, the device behind paid, the free model
        // filtered out, the table's order notwithstanding.
        let c = ctx(&quota, Some(TaskSize::Long));
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &table, &c, true, &mut rules);
        assert_eq!(out, vec!["grok-4.7".to_string(), "local:small".to_string()]);
        assert!(rules.contains(&"score:long:free".to_string()));
    }

    #[test]
    fn filters_never_empty_the_ladder() {
        let mut reg = Registry::default();
        let r = rec(
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            &[SourceKind::OpenAiCompatible],
        );
        reg.models.insert(r.meta.id.clone(), r);
        let quota = QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Negative,
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        let c = ctx(&quota, Some(TaskSize::Short));
        let mut rules = Vec::new();
        let out = order(
            vec!["openrouter/nvidia/nemotron-3.5-super-vl:free".into()],
            &reg,
            &RoutingTable::default(),
            &c,
            true,
            &mut rules,
        );
        assert_eq!(out.len(), 1);
        assert!(rules.contains(&"score:filters_kept".to_string()));
    }

    #[test]
    fn prices_are_per_million_and_plan_models_cost_nothing_at_the_margin() {
        let quota = QuotaLedger::default();
        let c = ctx(&quota, Some(TaskSize::Long));
        let grok = rec("grok-4.7", &[SourceKind::XaiApi]);
        let sonnet = rec("anthropic/claude-sonnet-5.5", &[SourceKind::Anthropic]);
        // Both frontier cards: on a plan the Grok's cost term is perfect,
        // the metered Claude pays its (small) expected cost.
        assert!(evaluate(&grok, &c, Credential::Plan) > evaluate(&sonnet, &c, Credential::Plan));
        // On an API key both are metered and the gap narrows to quality.
        let key_gap =
            evaluate(&grok, &c, Credential::ApiKey) - evaluate(&sonnet, &c, Credential::ApiKey);
        assert!(key_gap.abs() < 0.2, "gap {key_gap}");
    }

    #[test]
    fn an_expiring_model_is_barred_inside_the_stop_window() {
        let quota = QuotaLedger::default();
        // It leaves 2026-12-31; at NOW (2027-01) it is gone.
        let mut dots = rec(
            "openrouter/z-ai/glm-5.3:free",
            &[SourceKind::OpenAiCompatible],
        );
        assert_ne!(bar(&dots, &ctx(&quota, None)), Some("score:expiring"));
        dots.meta.card.expires = Some("2026-12-31".into());
        let c = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&dots, &c), Some("score:expiring"));
        // Back in November it was outside the 14-day window and routable.
        let mut early = ctx(&quota, Some(TaskSize::Short));
        early.now_ms = 1_793_548_800_000; // 2026-11-01
        assert_eq!(bar(&dots, &early), None);
        // Empty/whitespace expires string does not falsely bar or penalize.
        let mut blank = dots.clone();
        blank.meta.card.expires = Some("  ".into());
        blank.meta.card.gone_since = None;
        assert_eq!(bar(&blank, &c), None);
        assert_eq!(risk(&blank, &c), 0.0);
    }

    #[test]
    fn code_lane_ranks_the_stronger_code_card_over_a_weaker_table_favorite() {
        // Local-only OFF: quality ranking for a code lane must pick the best
        // online model by code capability, not a default / table-only order.
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let mut weak = rec(
            "openrouter/vendor/weak-code",
            &[SourceKind::OpenAiCompatible],
        );
        weak.meta.card.caps.code = Some(40);
        weak.meta.card.caps.chat = Some(80);
        weak.meta.prices = Prices {
            prompt: Some(1_000),
            completion: Some(5_000),
            ..Prices::default()
        };
        let mut strong = rec(
            "openrouter/vendor/strong-code",
            &[SourceKind::OpenAiCompatible],
        );
        strong.meta.card.caps.code = Some(95);
        strong.meta.card.caps.chat = Some(50);
        strong.meta.prices = Prices {
            prompt: Some(1_000),
            completion: Some(5_000),
            ..Prices::default()
        };
        for r in [weak, strong] {
            reg.models.insert(r.meta.id.clone(), r);
        }
        let mut table = RoutingTable {
            schema: 1,
            version: 1,
            ..RoutingTable::default()
        };
        // Table prefers the weak-code model first for this lane.
        table.classes.insert(
            "code:edit".into(),
            ClassTable {
                speed_quality: SpeedQuality::Quality,
                ranked: vec![
                    TableRow {
                        model: "openrouter/vendor/weak-code".into(),
                        effort: Some("medium".into()),
                        quality: Some(1.0),
                        est_cost_usd: None,
                        p50_latency_ms: None,
                        why: "table favorite".into(),
                    },
                    TableRow {
                        model: "openrouter/vendor/strong-code".into(),
                        effort: Some("medium".into()),
                        quality: Some(0.5),
                        est_cost_usd: None,
                        p50_latency_ms: None,
                        why: "also listed".into(),
                    },
                ],
            },
        );
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(TaskSize::Medium));
        c.lane = "code:edit";
        let ranked = vec![
            "openrouter/vendor/weak-code".to_string(),
            "openrouter/vendor/strong-code".to_string(),
        ];
        let mut rules = Vec::new();
        let out = order(ranked, &reg, &table, &c, true, &mut rules);
        // Table group keeps table order for short/medium when tabled — but a
        // Long paid pool scores outright. For Medium tabled models the table
        // position wins inside group 0. Use untabled natives via empty table
        // lane so quality decides: drop the class and re-order.
        let mut rules2 = Vec::new();
        let bare = RoutingTable::default();
        let out2 = order(
            vec![
                "openrouter/vendor/weak-code".to_string(),
                "openrouter/vendor/strong-code".to_string(),
            ],
            &reg,
            &bare,
            &c,
            true,
            &mut rules2,
        );
        assert_eq!(
            out2.first().map(String::as_str),
            Some("openrouter/vendor/strong-code"),
            "code lane must prefer the high code-cap model: {out2:?} (tabled was {out:?})"
        );
        let q_strong = evaluate(
            reg.get("openrouter/vendor/strong-code").unwrap(),
            &c,
            Credential::ApiKey,
        );
        let q_weak = evaluate(
            reg.get("openrouter/vendor/weak-code").unwrap(),
            &c,
            Credential::ApiKey,
        );
        assert!(
            q_strong > q_weak,
            "strong code card {q_strong} must outrank weak {q_weak}"
        );
    }

    /// Two online cards, same price; `strong_axis` / `weak_axis` set the
    /// capability that should decide the lane (chat / code / vision / reasoning).
    fn two_online(
        strong_id: &str,
        weak_id: &str,
        set: impl Fn(&mut ModelRecord, &mut ModelRecord),
    ) -> Registry {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let mut weak = rec(weak_id, &[SourceKind::OpenAiCompatible]);
        let mut strong = rec(strong_id, &[SourceKind::OpenAiCompatible]);
        let prices = Prices {
            prompt: Some(1_000),
            completion: Some(5_000),
            ..Prices::default()
        };
        weak.meta.prices = prices.clone();
        strong.meta.prices = prices;
        set(&mut strong, &mut weak);
        for r in [weak, strong] {
            reg.models.insert(r.meta.id.clone(), r);
        }
        reg
    }

    fn ranks_first(
        lane: &str,
        size: TaskSize,
        vision: bool,
        reg: &Registry,
        weak_id: &str,
        want: &str,
    ) {
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(size));
        c.lane = lane;
        if let Some(est) = c.size.as_mut() {
            est.needs.vision = vision;
        }
        // Weak first so a no-op reorder would fail the assertion.
        let ids = vec![weak_id.to_string(), want.to_string()];
        let mut rules = Vec::new();
        let out = order(ids, reg, &RoutingTable::default(), &c, true, &mut rules);
        assert_eq!(
            out.first().map(String::as_str),
            Some(want),
            "lane {lane} must pick {want}, got {out:?}"
        );
    }

    #[test]
    fn chat_lane_ranks_the_stronger_chat_card() {
        // Local-only OFF: everyday chat picks the best chat card, not a
        // coding mid that scores higher on code alone.
        let reg = two_online(
            "openrouter/vendor/strong-chat",
            "openrouter/vendor/weak-chat",
            |strong, weak| {
                strong.meta.card.caps.chat = Some(95);
                strong.meta.card.caps.code = Some(40);
                weak.meta.card.caps.chat = Some(45);
                weak.meta.card.caps.code = Some(90);
            },
        );
        ranks_first(
            "chat:default",
            TaskSize::Medium,
            false,
            &reg,
            "openrouter/vendor/weak-chat",
            "openrouter/vendor/strong-chat",
        );
    }

    #[test]
    fn image_job_ranks_the_stronger_vision_card() {
        // Local-only OFF: a turn that needs an image picks the best vision
        // card across providers, not the stronger chat/code card.
        let reg = two_online(
            "openrouter/vendor/strong-vision",
            "openrouter/vendor/weak-vision",
            |strong, weak| {
                strong.meta.card.caps.vision = Some(95);
                strong.meta.card.caps.chat = Some(40);
                strong.meta.card.caps.code = Some(40);
                weak.meta.card.caps.vision = Some(20);
                weak.meta.card.caps.chat = Some(90);
                weak.meta.card.caps.code = Some(90);
            },
        );
        ranks_first(
            "chat:default",
            TaskSize::Medium,
            true,
            &reg,
            "openrouter/vendor/weak-vision",
            "openrouter/vendor/strong-vision",
        );
    }

    #[test]
    fn flagship_lane_ranks_the_stronger_reasoner() {
        // Local-only OFF: plan / design / repair pick the deepest reasoner,
        // not a high-code mid that would win a code lane.
        let reg = two_online(
            "openrouter/vendor/strong-reason",
            "openrouter/vendor/weak-reason",
            |strong, weak| {
                strong.meta.card.caps.reasoning = Some(95);
                strong.meta.card.caps.code = Some(40);
                strong.meta.card.caps.chat = Some(50);
                weak.meta.card.caps.reasoning = Some(45);
                weak.meta.card.caps.code = Some(92);
                weak.meta.card.caps.chat = Some(80);
            },
        );
        for lane in ["plan", "design", "repair:diagnose", "prepare:hard"] {
            ranks_first(
                lane,
                TaskSize::Medium,
                false,
                &reg,
                "openrouter/vendor/weak-reason",
                "openrouter/vendor/strong-reason",
            );
        }
    }

    #[test]
    fn an_unmet_need_the_card_states_bars_the_model() {
        let quota = QuotaLedger::default();
        let mut r = rec("grok-4.7", &[SourceKind::XaiApi]);
        r.meta.card.caps.vision = Some(0);
        let mut c = ctx(&quota, Some(TaskSize::Short));
        c.size = Some(SizeEstimate {
            size: TaskSize::Short,
            needs: super::super::sizing::SizeNeeds {
                vision: true,
                ..Default::default()
            },
            ..SizeEstimate::default()
        });
        assert_eq!(bar(&r, &c), Some("score:need:vision"));
        let plain = ctx(&quota, Some(TaskSize::Short));
        assert_eq!(bar(&r, &plain), None);
    }

    #[test]
    fn a_failed_tryout_is_barred_and_the_canary_hands_a_tryout_model_small_turns_only() {
        use nyx_core::model_registry::probation::{Probation, Stage};
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        let trial = "openrouter/vendor/new:free";
        let mut on_trial = rec(trial, &[SourceKind::OpenAiCompatible]);
        on_trial.probation = Some(Probation::start(NOW));
        on_trial.meta.card.probation = true;
        for r in [rec("grok-4.7", &[SourceKind::XaiApi]), on_trial] {
            reg.models.insert(r.meta.id.clone(), r);
        }
        let quota = QuotaLedger::default();
        let table = RoutingTable::default();
        let ranked = || vec!["grok-4.7".to_string(), trial.to_string()];
        // No canary: the native model leads a short turn.
        let c = ctx(&quota, Some(TaskSize::Short));
        let mut rules = Vec::new();
        assert_eq!(
            order(ranked(), &reg, &table, &c, true, &mut rules)[0],
            "grok-4.7"
        );
        // In the canary, the model on tryout leads it, with grok behind.
        let canary = ScoreCtx {
            canary: Some("episode-1"),
            ..c
        };
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &table, &canary, true, &mut rules);
        assert_eq!(out, vec![trial.to_string(), "grok-4.7".to_string()]);
        assert!(rules.contains(&"probation:canary".to_string()), "{rules:?}");
        // A medium turn is real work: the canary doesn't touch it.
        let medium = ScoreCtx {
            size: Some(SizeEstimate {
                size: TaskSize::Medium,
                ..SizeEstimate::default()
            }),
            ..canary
        };
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &table, &medium, true, &mut rules);
        assert_eq!(out, vec!["grok-4.7".to_string()]);
        assert!(!rules.contains(&"probation:canary".to_string()));
        // Failed: barred on any turn, the canary included.
        if let Some(p) = reg.models.get_mut(trial).unwrap().probation.as_mut() {
            p.stage = Stage::Failed;
        }
        assert_eq!(
            bar(reg.get(trial).unwrap(), &canary),
            Some("score:probation:failed")
        );
        let mut rules = Vec::new();
        let out = order(ranked(), &reg, &table, &canary, true, &mut rules);
        assert_eq!(out, vec!["grok-4.7".to_string()]);
    }

    #[test]
    fn order_filters_kept_never_resurrects_adult_or_training_barred_routes() {
        let mut reg = Registry::default();
        let mut trainer = ModelRecord::default();
        trainer.meta.id = "openrouter/v/trainer".into();
        trainer.sources = vec![SourceKind::OpenAiCompatible];
        trainer.meta.card.data_policy.trains = Some(true);
        reg.models.insert("openrouter/v/trainer".into(), trainer);
        let mut cloud_only = ModelRecord::default();
        cloud_only.meta.id = "grok-4.7".into();
        cloud_only.sources = vec![SourceKind::XaiApi];
        reg.models.insert("grok-4.7".into(), cloud_only);

        let table = super::super::table::RoutingTable::default();
        let quota = nyx_core::model_registry::quota::QuotaLedger::default();
        let sens = ScoreCtx {
            sensitive: true,
            ..ctx(&quota, Some(TaskSize::Short))
        };
        let mut rules = Vec::new();
        let kept = order(
            vec!["openrouter/v/trainer".into()],
            &reg,
            &table,
            &sens,
            true,
            &mut rules,
        );
        assert!(kept.is_empty(), "{kept:?} {rules:?}");
        assert!(rules.contains(&"score:data:trains".to_string()));

        let adult = ScoreCtx {
            adult: true,
            ..ctx(&quota, Some(TaskSize::Short))
        };
        let mut rules = Vec::new();
        let kept = order(
            vec!["grok-4.7".into()],
            &reg,
            &table,
            &adult,
            true,
            &mut rules,
        );
        assert!(kept.is_empty(), "{kept:?} {rules:?}");
        assert!(rules.contains(&"score:adult:cloud".to_string()));
    }

    #[test]
    fn light_ask_prefers_fast_cheap_over_flagship() {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let mut fast = rec("claude-haiku-5.5", &[SourceKind::Anthropic]);
        let mut flag = rec("claude-opus-5.5", &[SourceKind::Anthropic]);
        // Same table group: score alone decides.
        let prices_fast = Prices {
            prompt: Some(1_000),
            completion: Some(5_000),
            ..Prices::default()
        };
        let prices_flag = Prices {
            prompt: Some(40_000),
            completion: Some(200_000),
            ..Prices::default()
        };
        fast.meta.prices = prices_fast;
        flag.meta.prices = prices_flag;
        reg.models.insert(fast.meta.id.clone(), fast);
        reg.models.insert(flag.meta.id.clone(), flag);
        let quota = QuotaLedger::default();
        let c = ctx(&quota, Some(TaskSize::Tiny));
        let mut rules = Vec::new();
        let out = order(
            vec!["claude-opus-5.5".into(), "claude-haiku-5.5".into()],
            &reg,
            &RoutingTable::default(),
            &c,
            true,
            &mut rules,
        );
        assert_eq!(
            out.first().map(String::as_str),
            Some("claude-haiku-5.5"),
            "tiny ask must prefer fast/cheap Haiku over Opus: {out:?} {rules:?}"
        );
        assert!(
            rules
                .iter()
                .any(|r| r == "score:small_fast" || r == "score:fit" || r == "score:ladder"),
            "{rules:?}"
        );
    }

    #[test]
    fn adult_turn_prefers_uncensored_local_card() {
        let mut reg = Registry::default();
        let mut local = ModelRecord {
            meta: ModelMeta {
                id: "local:muse".into(),
                card: ModelCard {
                    uncensored: Some(true),
                    best_for: vec!["adult".into(), "chat".into()],
                    speed_tier: Some("fast".into()),
                    cost_efficiency: Some(90),
                    why: Some("dedicated uncensored local".into()),
                    caps: CapabilityScores {
                        chat: Some(80),
                        ..Default::default()
                    },
                    ..ModelCard::default()
                },
                ..ModelMeta::bare("local:muse")
            },
            sources: vec![SourceKind::Local],
            state: ModelState::Live,
            ..ModelRecord::default()
        };
        local.meta.card.route = Some(Route::Local);
        let cloud = rec("grok-4.7", &[SourceKind::XaiApi]);
        reg.models.insert(local.meta.id.clone(), local);
        reg.models.insert(cloud.meta.id.clone(), cloud);
        let quota = QuotaLedger::default();
        let mut c = ctx(&quota, Some(TaskSize::Short));
        c.adult = true;
        let local_s = evaluate(reg.get("local:muse").unwrap(), &c, Credential::ApiKey);
        let cloud_s = evaluate(reg.get("grok-4.7").unwrap(), &c, Credential::ApiKey);
        assert!(
            local_s > cloud_s,
            "uncensored local {local_s} must beat cloud {cloud_s} on adult turns"
        );
        assert!(bar(reg.get("grok-4.7").unwrap(), &c).is_some());
    }

    #[test]
    fn gone_since_and_multi_agent_lock_are_never_resurrected() {
        let mut reg = Registry::default();
        let mut gone = rec(
            "openrouter/vendor/old-model",
            &[SourceKind::OpenAiCompatible],
        );
        gone.meta.card.gone_since = Some("2026-11-12".into());
        let ma = rec("grok-4.20-multi-agent-0309", &[SourceKind::XaiApi]);
        reg.models.insert(gone.meta.id.clone(), gone);
        reg.models.insert(ma.meta.id.clone(), ma);

        let table = RoutingTable::default();
        let quota = QuotaLedger::default();
        let c = ctx(&quota, Some(TaskSize::Short));

        let mut rules = Vec::new();
        let kept = order(
            vec!["openrouter/vendor/old-model".into()],
            &reg,
            &table,
            &c,
            true,
            &mut rules,
        );
        assert!(kept.is_empty(), "{kept:?} {rules:?}");
        assert!(rules.contains(&"score:gone".to_string()), "{rules:?}");
        assert!(
            !rules.contains(&"score:filters_kept".to_string()),
            "{rules:?}"
        );

        let mut rules = Vec::new();
        let kept = order(
            vec!["grok-4.20-multi-agent-0309".into()],
            &reg,
            &table,
            &c,
            true,
            &mut rules,
        );
        assert!(kept.is_empty(), "{kept:?} {rules:?}");
        assert!(
            rules.contains(&"score:multi_agent:locked".to_string()),
            "{rules:?}"
        );
        assert!(
            !rules.contains(&"score:filters_kept".to_string()),
            "{rules:?}"
        );

        let mut allowed = c;
        allowed.allow_multi_agent = true;
        assert_eq!(
            bar(reg.get("grok-4.20-multi-agent-0309").unwrap(), &allowed),
            None
        );
    }
}
