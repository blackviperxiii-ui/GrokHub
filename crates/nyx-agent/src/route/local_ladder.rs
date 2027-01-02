//! Local model surface partition and Light <-> Standard hot-swap ladder.
//!
//! Policy:
//! - Chat prefers light and standard general local models. A coding model
//!   takes it when nothing else is installed: a model's category alone never
//!   sends a chat to the cloud.
//! - Code uses coding-tagged local models only.
//! - Only one local model may run at a time (never in parallel).
//! - Both Chat and Code hot-swap between their Light and Standard tiers
//!   (escalate when a turn needs it, de-escalate back to Light on calm
//!   follow-ups).

use std::cell::RefCell;
use std::collections::BTreeMap;

use nyx_core::local_facts::routing::{self, Domain};
use nyx_core::local_facts::ToolStanding;
use nyx_core::local_setup::{self, ModelKind, UseCase};

use super::{ladder, local, local_scale, sizing};

pub mod records;

thread_local! {
    /// Measured decode tok/s by model id (bare or prefixed). Used by
    /// [`pick_fastest_casual`] when present; catalog priors fill in otherwise.
    static MEASURED_TPS: RefCell<BTreeMap<String, f64>> = const { RefCell::new(BTreeMap::new()) };
}

/// Record a measured decode speed for casual cold-start ranking.
pub fn note_measured_tps(id: &str, decode_tok_s: f64) {
    let bare = bare_id(id.trim());
    if bare.is_empty() || !decode_tok_s.is_finite() || decode_tok_s <= 0.0 {
        return;
    }
    MEASURED_TPS.with(|m| {
        m.borrow_mut().insert(bare.to_string(), decode_tok_s);
    });
}

/// Clear measured speeds (tests / wiped profile).
pub fn clear_measured_tps() {
    MEASURED_TPS.with(|m| m.borrow_mut().clear());
}

fn measured_tps(id: &str) -> Option<f64> {
    let bare = bare_id(id.trim());
    MEASURED_TPS.with(|m| {
        let map = m.borrow();
        map.get(bare).or_else(|| map.get(id.trim())).copied()
    })
}

/// Which product surface is requesting a local model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSurface {
    Chat,
    Code,
}

/// Two-step local capacity ladder within a surface (hot-swaps both ways).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalTier {
    /// Fast, lightweight local tier for casual / simple turns.
    Light,
    /// Full standard local tier when a turn needs deeper reasoning or context.
    Standard,
}

impl LocalTier {
    /// Stable rule id recorded on a [`super::Route`] when this tier is chosen.
    pub const fn rule(self) -> &'static str {
        match self {
            Self::Light => "local:ladder:light",
            Self::Standard => "local:ladder:standard",
        }
    }
}

/// Hard invariant: never run two local models in parallel.
pub const fn parallel_local_allowed() -> bool {
    false
}

/// Strip an optional `local:` prefix.
fn bare_id(id: &str) -> &str {
    let trimmed = id.trim();
    trimmed.strip_prefix(local::LOCAL_PREFIX).unwrap_or(trimmed)
}

/// True when `id` is a runnable chat/coding LLM of the kind `surface` prefers.
///
/// - [`LocalSurface::Chat`] prefers non-coding chat/reasoning models
///   (never drafters, projectors, voice, or image/video generators).
/// - [`LocalSurface::Code`] admits coding-tagged local models only.
pub fn fits_surface(surface: LocalSurface, id: &str) -> bool {
    let raw = id.trim();
    if raw.is_empty() {
        return false;
    }
    let bare = bare_id(raw);
    if let Some(m) = local_setup::model_by_id(bare) {
        if m.is_drafter || !matches!(m.kind, ModelKind::Chat | ModelKind::Big) {
            return false;
        }
        let is_coding = local_setup::use_case(m.id) == UseCase::Coding;
        return match surface {
            LocalSurface::Chat => !is_coding,
            LocalSurface::Code => is_coding,
        };
    }
    if let Some(code) = records::listed_skill(raw, Domain::Code) {
        return match surface {
            LocalSurface::Chat => true,
            LocalSurface::Code => code >= routing::current().thresholds().standard,
        };
    }
    let is_coding = local::is_coding_local_id(raw);
    match surface {
        LocalSurface::Chat => !is_coding,
        LocalSurface::Code => is_coding,
    }
}

/// True when `id` is an installed LLM a chat can run on: one Chat prefers, or
/// a coding model, which follows instructions as well.
pub fn can_chat(id: &str) -> bool {
    fits_surface(LocalSurface::Chat, id) || fits_surface(LocalSurface::Code, id)
}

/// True when `id` is a Reasoning / thinking local variant (or catalog-tagged
/// to avoid quick chat). Casual turns must not land here: they add "Thought
/// for Ns" latency and flap VRAM off the fast everyday model.
pub fn is_reasoning_local(id: &str) -> bool {
    let bare = bare_id(id.trim());
    if bare.is_empty() {
        return false;
    }
    if let Some(m) = local_setup::model_by_id(bare) {
        // Coding specialists may carry a reasoning badge for agentic work;
        // they are not the "Reasoning" chat variants that flap casual turns.
        if local_setup::use_case(m.id) == UseCase::Coding {
            return false;
        }
        if local_setup::use_case(m.id) == UseCase::Reasoning {
            return true;
        }
        if m.badges.contains(&"reasoning") {
            return true;
        }
        if m.avoid_for.contains(&"chat_quick") && m.best_for.contains(&"reasoning") {
            return true;
        }
        return false;
    }
    let low = bare.to_ascii_lowercase();
    low.contains("reasoning") || low.contains("reasoner") || low.contains("thinking")
}

/// True when `id` is a good casual/small-talk local: chat-capable and not a
/// reasoning variant. Coding specialists count here so a warm coder can answer
/// without a reload; [`pick_fastest_casual`] still prefers Chat-surface
/// everyday models when choosing what to start.
pub fn fits_casual(id: &str) -> bool {
    if !can_chat(id) {
        return false;
    }
    !is_reasoning_local(id)
}

/// Catalog tok/s prior for ranking casual models (GPU when known, else CPU).
fn casual_speed_prior(id: &str) -> u32 {
    let bare = bare_id(id.trim());
    local_setup::model_by_id(bare)
        .map(|m| {
            let gpu = m.tok_s.gpu;
            if gpu > 0 {
                gpu
            } else if m.tok_s.unified > 0 {
                m.tok_s.unified
            } else {
                m.tok_s.cpu
            }
        })
        .unwrap_or(0)
}

/// Measured tok/s when known, else the catalog speed prior. No hardcoded
/// model ids or hardware names — ranking is data-driven.
fn casual_speed_score(id: &str) -> u32 {
    measured_tps(id)
        .map(|t| t.round() as u32)
        .unwrap_or_else(|| casual_speed_prior(id))
}

/// The fastest capable casual chat model in `candidates` (hardware-agnostic:
/// measured tok/s when available, else catalog speed prior, then lighter
/// footprint). Prefers Chat-surface everyday models that [`fits_casual`]; if
/// none remain, falls back to any [`fits_casual`] / [`can_chat`] candidate so a
/// machine with only a reasoner or coder still answers.
pub fn pick_fastest_casual<'a>(candidates: &[&'a str]) -> Option<&'a str> {
    let casual: Vec<&'a str> = candidates
        .iter()
        .copied()
        .filter(|id| fits_casual(id))
        .collect();
    // Everyday chat models first so a cold start with both gemma and a coder
    // lands on gemma (#3651). Coders remain in the outer casual set so a warm
    // coder can still be reused via fits_casual.
    let everyday: Vec<&'a str> = casual
        .iter()
        .copied()
        .filter(|id| fits_surface(LocalSurface::Chat, id))
        .collect();
    let pool: &[&'a str] = if !everyday.is_empty() {
        &everyday
    } else if !casual.is_empty() {
        &casual
    } else {
        // Last resort: any chat-capable model, still preferring non-reasoners
        // via the sort below when mixed.
        candidates
    };
    pool.iter()
        .copied()
        .filter(|id| can_chat(id))
        .max_by(|a, b| {
            let reason_rank = |id: &str| !is_reasoning_local(id);
            reason_rank(a)
                .cmp(&reason_rank(b))
                .then(casual_speed_score(a).cmp(&casual_speed_score(b)))
                .then_with(|| rank_mb(b).cmp(&rank_mb(a)))
                .then_with(|| b.cmp(a))
        })
}

/// Classify a local model id into the surface's [`LocalTier::Light`] or
/// [`LocalTier::Standard`] rung.
pub fn model_tier(id: &str) -> LocalTier {
    let raw = id.trim();
    let bare = bare_id(raw);
    if raw == "local:tiny" || bare == "tiny" || bare.starts_with("tiny-") {
        return LocalTier::Light;
    }
    if raw == "local:small" || bare == "small" {
        return LocalTier::Standard;
    }
    if let Some(m) = local_setup::model_by_id(bare) {
        if m.route == "local:tiny" || matches!(m.tier, "T1" | "T2") {
            return LocalTier::Light;
        }
        if local_setup::use_case(m.id) == UseCase::Coding {
            // Within the coding catalog, lighter coding models (<= ~16.2 GiB,
            // e.g. Devstral Small 2 24B) serve the Light rung while heavier
            // coding models (Qwen3-Coder 30B) serve the Standard rung.
            return if m.run_mb <= 17_000 {
                LocalTier::Light
            } else {
                LocalTier::Standard
            };
        }
        return LocalTier::Standard;
    }
    match local::model_params_b(raw) {
        Some(b) if b <= 9.0 => LocalTier::Light,
        _ => LocalTier::Standard,
    }
}

/// Approximate memory footprint used to rank models within a tier.
pub(crate) fn rank_mb(id: &str) -> u64 {
    let raw = id.trim();
    let bare = bare_id(raw);
    if let Some(m) = local_setup::model_by_id(bare) {
        return m.run_mb;
    }
    if raw == "local:tiny" || bare == "tiny" {
        return 3_500;
    }
    if raw == "local:small" || bare == "small" {
        return 9_000;
    }
    local::model_params_b(raw)
        .map(|b| (b * 600.0) as u64)
        .unwrap_or(8_000)
}

/// Choose [`LocalTier::Light`] or [`LocalTier::Standard`] for the current turn.
///
/// Escalates to `Standard` when the turn asks for deeper reasoning, climbed
/// the ladder, or runs a heavy skill; drops back to `Light` on casual / calm
/// follow-up turns so hot-swaps work in both directions. Context only
/// escalates when the required tokens exceed 85% of the loaded model's real
/// window (`loaded_ctx`); with no known window, length alone never escalates.
#[allow(clippy::too_many_arguments)]
pub fn tier_for_turn(
    text: &str,
    class: &str,
    ctx_tokens: u64,
    difficulty: f64,
    steer: ladder::Steer,
    pick: Option<&ladder::Pick>,
    size: Option<sizing::TaskSize>,
    heavy_skill: bool,
    prior_user: &[&str],
    loaded_ctx: Option<u64>,
) -> LocalTier {
    let tokens = (text.len() as u64).div_ceil(4);
    // Card/task agentic asks escalate to Standard. Ordinary coding ("fix typo")
    // stays on the Light↔Standard hot-swap from steer/difficulty/size alone.
    let agentic_turn = matches!(
        super::action_intent::classify(text, prior_user)
            .as_ref()
            .map(|i| i.kind),
        Some(super::action_intent::ActionKind::Agentic)
    );
    // Escalate for context only past 85% of the loaded window. Unknown window
    // → no context escalation (the old fixed 4_000-token / 220-char cliffs
    // swapped casual chat for no real need).
    let context_escalated = loaded_ctx
        .filter(|&w| w > 0)
        .is_some_and(|w| ctx_tokens.saturating_mul(100) >= w.saturating_mul(85));
    let escalated = agentic_turn
        || heavy_skill
        || steer == ladder::Steer::Harder
        || pick.is_some_and(|p| p.moved == ladder::Move::Up)
        || matches!(size, Some(sizing::TaskSize::Long))
        || difficulty >= 0.65
        || context_escalated
        || local_scale::need(class, tokens, text) == local_scale::Need::Hard;
    if escalated {
        LocalTier::Standard
    } else {
        LocalTier::Light
    }
}

/// Known engine tool-call standing for a local model on `engine_build`:
/// the catalog's facts, then the routing facts for that exact id, then tool
/// results measured here, then what its GGUF architecture is known for. A
/// model nothing is known about is usable but not the default.
pub fn coding_tool_standing(id: &str, engine_build: Option<u32>) -> ToolStanding {
    local_setup::recorded_standing(bare_id(id), engine_build)
        .unwrap_or_else(|| records::measured_standing(id.trim(), engine_build))
}

fn surface_domain(surface: LocalSurface) -> Domain {
    match surface {
        LocalSurface::Chat => Domain::Chat,
        LocalSurface::Code => Domain::Code,
    }
}

/// `pick`, or a faster model of the same capability in `pool` when both
/// have a measured speed.
fn faster_peer<'a>(
    pick: &'a str,
    pool: &[&'a str],
    domain: Domain,
    engine_build: Option<u32>,
) -> &'a str {
    if pool.len() < 2 {
        return pick;
    }
    let speed = |id: &str| measured_tps(id).or_else(|| records::cached_speed(id, engine_build));
    let Some(mut best_speed) = speed(pick) else {
        return pick;
    };
    let Some(skill) = records::quick_skill(pick, domain) else {
        return pick;
    };
    let limits = routing::current().thresholds();
    let mut best = pick;
    for &id in pool {
        if id == pick || !records::quick_skill(id, domain).is_some_and(|s| limits.tied(s, skill)) {
            continue;
        }
        if let Some(s) = speed(id)
            && (s > best_speed || (s == best_speed && best != pick && id < best))
        {
            best = id;
            best_speed = s;
        }
    }
    best
}

/// The strongest of a pool made only of models outside the catalog whose
/// skills the routing facts list.
fn strongest_listed<'a>(pool: &[&'a str], domain: Domain) -> Option<&'a str> {
    let scored: Vec<(&str, u8)> = pool
        .iter()
        .map(|&id| records::listed_skill(id, domain).map(|s| (id, s)))
        .collect::<Option<_>>()?;
    scored
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(id, _)| id)
}

#[cfg(test)]
thread_local! {
    static ENGINE_BUILD_FOR_TESTS: std::cell::Cell<Option<Option<u32>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct EngineBuildForTests(Option<Option<u32>>);

#[cfg(test)]
impl EngineBuildForTests {
    pub(crate) fn set(build: Option<u32>) -> Self {
        Self(ENGINE_BUILD_FOR_TESTS.with(|c| c.replace(Some(build))))
    }
}

#[cfg(test)]
impl Drop for EngineBuildForTests {
    fn drop(&mut self) {
        ENGINE_BUILD_FOR_TESTS.with(|c| c.set(self.0));
    }
}

/// Currently installed llama.cpp build number, when known.
pub fn current_engine_build() -> Option<u32> {
    #[cfg(test)]
    if let Some(over) = ENGINE_BUILD_FOR_TESTS.with(std::cell::Cell::get) {
        return over;
    }
    nyx_core::runtime_download::marked_build(&crate::perm::app_config_dir())
}

/// Pick the best candidate for `(surface, tier)` from `candidates`.
///
/// Filters `candidates` by [`fits_surface`]. On [`LocalSurface::Code`],
/// models with `ToolStanding::Held` are skipped, and `ToolStanding::Clear`
/// models are preferred over `ToolStanding::NotDefault`. Outside casual
/// chat, a faster measured model of the same capability wins the tie.
pub fn pick_for_tier<'a>(
    surface: LocalSurface,
    tier: LocalTier,
    candidates: &[&'a str],
) -> Option<&'a str> {
    pick_for_tier_with_build(surface, tier, candidates, current_engine_build())
}

/// Pure variant of [`pick_for_tier`] parameterized by `engine_build`.
pub fn pick_for_tier_with_build<'a>(
    surface: LocalSurface,
    tier: LocalTier,
    candidates: &[&'a str],
    engine_build: Option<u32>,
) -> Option<&'a str> {
    let of = |kind: LocalSurface| -> Vec<&'a str> {
        candidates
            .iter()
            .copied()
            .filter(|id| fits_surface(kind, id))
            .collect()
    };
    let mut eligible = of(surface);
    if eligible.is_empty() && surface == LocalSurface::Chat {
        eligible = of(LocalSurface::Code);
    }
    if surface == LocalSurface::Code {
        eligible.retain(|id| coding_tool_standing(id, engine_build) != ToolStanding::Held);
        let clear: Vec<&'a str> = eligible
            .iter()
            .copied()
            .filter(|id| coding_tool_standing(id, engine_build) == ToolStanding::Clear)
            .collect();
        if !clear.is_empty() {
            eligible = clear;
        }
    }
    if eligible.is_empty() {
        return None;
    }
    // Casual Light chat: never pick a Reasoning variant when a general chat
    // model is installed. Prefer the fastest capable everyday model.
    if surface == LocalSurface::Chat && tier == LocalTier::Light {
        let casual: Vec<&'a str> = eligible
            .iter()
            .copied()
            .filter(|id| fits_casual(id))
            .collect();
        let light_casual: Vec<&'a str> = casual
            .iter()
            .copied()
            .filter(|id| model_tier(id) == LocalTier::Light)
            .collect();
        let pool: &[&'a str] = if !light_casual.is_empty() {
            &light_casual
        } else if !casual.is_empty() {
            &casual
        } else {
            &eligible
        };
        return pick_fastest_casual(pool).or_else(|| {
            pool.iter()
                .copied()
                .min_by(|a, b| rank_mb(a).cmp(&rank_mb(b)).then_with(|| a.cmp(b)))
        });
    }
    let in_tier: Vec<&'a str> = eligible
        .iter()
        .copied()
        .filter(|id| model_tier(id) == tier)
        .collect();
    let pool = if in_tier.is_empty() {
        &eligible
    } else {
        &in_tier
    };
    let domain = surface_domain(surface);
    let pick = strongest_listed(pool, domain).or_else(|| match tier {
        LocalTier::Light => pool
            .iter()
            .copied()
            .min_by(|a, b| rank_mb(a).cmp(&rank_mb(b)).then_with(|| a.cmp(b))),
        LocalTier::Standard => pool
            .iter()
            .copied()
            .max_by(|a, b| rank_mb(a).cmp(&rank_mb(b)).then_with(|| b.cmp(a))),
    })?;
    Some(faster_peer(pick, pool, domain, engine_build))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::local::{self, LocalGate, LocalRuntime};
    use crate::route::table::RoutingTable;
    use crate::route::{ladder, local_resident, local_swap, RouteInput, Router};
    use nyx_core::model_registry::profile::ModelProfile;
    use nyx_core::model_registry::{
        CatalogSource, Credential, Listing, ModelMeta, Prices, Registry, SourceKind,
    };
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    const CHAT_LIGHT: &str = "gemma-4-e2b-it-abliterated-q4_k";
    const CHAT_STANDARD: &str = "gemma-4-26b-a4b-it-abliterated-q4_k";
    const CODE_LIGHT: &str = "devstral-small2-24b-q4_k_m";
    const CODE_STANDARD: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
    const REASON_8B: &str = "mistral-ministral3-8b-reasoning-q4_k_m";
    const CLOUD_MODEL: &str = "grok-4.7";

    struct FakeRt;
    impl LocalRuntime for FakeRt {
        fn classify(&self, _text: &str, labels: &[&str]) -> Result<Value, String> {
            Ok(json!({ "label": labels[0], "score": 0.9 }))
        }
        fn summarize(&self, _text: &str, _max_words: u32) -> Result<Value, String> {
            Ok(json!({ "summary": "ok" }))
        }
        fn difficulty(&self, _text: &str) -> Result<Value, String> {
            Ok(json!({ "d": 0.4 }))
        }
        fn chat_stream(
            &self,
            _messages: &[local::ChatMessage],
            on_delta: &mut dyn FnMut(&str),
        ) -> Result<String, String> {
            on_delta("ok");
            Ok("ok".into())
        }
    }

    fn local_meta(id: &str) -> ModelMeta {
        ModelMeta {
            id: id.into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            prices: Prices::default(),
            ..ModelMeta::default()
        }
    }

    fn cloud_meta(id: &str) -> ModelMeta {
        ModelMeta {
            id: id.into(),
            context_length: Some(256_000),
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            tool_calling: Some(true),
            prices: Prices {
                prompt: Some(3),
                cached: Some(1),
                completion: Some(15),
                ..Prices::default()
            },
            ..ModelMeta::default()
        }
    }

    fn catalog_registry(include_chat_local: bool, include_code_local: bool) -> Registry {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        let mut locals = Vec::new();
        if include_chat_local {
            locals.push(local_meta(CHAT_LIGHT));
            locals.push(local_meta(CHAT_STANDARD));
        }
        if include_code_local {
            locals.push(local_meta(CODE_LIGHT));
            locals.push(local_meta(CODE_STANDARD));
        }
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::XaiApi, vec![cloud_meta(CLOUD_MODEL)]),
                Listing::new(SourceKind::Local, locals),
            ],
            &[],
            1,
        );
        reg
    }

    fn base_input<'a>(
        class: &'a str,
        code_surface: bool,
        text: &'a str,
        d: f64,
        gate: LocalGate,
    ) -> RouteInput<'a> {
        RouteInput {
            provider: "xai",
            class,
            current_model: CLOUD_MODEL,
            d,
            ctx_tokens: 200,
            text,
            code_surface,
            local: gate,
            local_coding_first: code_surface,
            chat_online_first: !code_surface,
            ..RouteInput::default()
        }
    }

    #[test]
    fn go_ahead_with_prior_agentic_ask_escalates_to_standard() {
        let prior = ["Please pick up the Ready card on the board and implement the fix."];
        assert_eq!(
            tier_for_turn(
                "ok get it done",
                "chat:default",
                0,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &prior,
                None,
            ),
            LocalTier::Standard,
            "go-ahead that inherits a card ask must climb to Standard"
        );
        assert_eq!(
            tier_for_turn(
                "ok get it done",
                "chat:default",
                0,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &[],
                None,
            ),
            LocalTier::Light,
            "bare go-ahead with no prior stays Light"
        );
    }

    #[test]
    fn ac8_context_escalation_uses_loaded_window_not_fixed_cliffs() {
        // On an 8_192-token window: 4_500 and 6_000 stay Light; past 85% may escalate.
        // The old 220-char rule no longer escalates casual chat.
        let long_chars = "x".repeat(300);
        assert_eq!(
            tier_for_turn(
                &long_chars,
                "chat:default",
                4_500,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &[],
                Some(8_192),
            ),
            LocalTier::Light,
            "4_500 / 8192 is under 85%"
        );
        assert_eq!(
            tier_for_turn(
                &long_chars,
                "chat:default",
                6_000,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &[],
                Some(8_192),
            ),
            LocalTier::Light,
            "6_000 / 8192 is under 85%"
        );
        assert_eq!(
            tier_for_turn(
                "hi",
                "chat:default",
                7_000,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &[],
                Some(8_192),
            ),
            LocalTier::Standard,
            "7_000 / 8192 is past 85%"
        );
        assert_eq!(
            tier_for_turn(
                &long_chars,
                "chat:default",
                6_000,
                0.1,
                ladder::Steer::None,
                None,
                None,
                false,
                &[],
                None,
            ),
            LocalTier::Light,
            "unknown window: no context escalation"
        );
    }

    #[test]
    fn surface_partition_and_no_parallel_local_invariants() {
        assert!(!parallel_local_allowed());
        assert!(!local_resident::can_fit_chat_beside_code(Path::new("/tmp")));

        assert!(fits_surface(LocalSurface::Chat, CHAT_LIGHT));
        assert!(fits_surface(LocalSurface::Chat, CHAT_STANDARD));
        assert!(!fits_surface(LocalSurface::Chat, CODE_LIGHT));
        assert!(!fits_surface(LocalSurface::Chat, CODE_STANDARD));

        assert!(fits_surface(LocalSurface::Code, CODE_LIGHT));
        assert!(fits_surface(LocalSurface::Code, CODE_STANDARD));
        assert!(!fits_surface(LocalSurface::Code, CHAT_LIGHT));
        assert!(!fits_surface(LocalSurface::Code, CHAT_STANDARD));

        assert_eq!(model_tier(CHAT_LIGHT), LocalTier::Light);
        assert_eq!(model_tier(CHAT_STANDARD), LocalTier::Standard);
        assert_eq!(model_tier(CODE_LIGHT), LocalTier::Light);
        assert_eq!(model_tier(CODE_STANDARD), LocalTier::Standard);

        let all = [CHAT_LIGHT, CHAT_STANDARD, CODE_LIGHT, CODE_STANDARD];
        assert_eq!(
            pick_for_tier(LocalSurface::Chat, LocalTier::Light, &all),
            Some(CHAT_LIGHT)
        );
        assert_eq!(
            pick_for_tier(LocalSurface::Chat, LocalTier::Standard, &all),
            Some(CHAT_STANDARD)
        );
        assert_eq!(
            pick_for_tier(LocalSurface::Code, LocalTier::Light, &all),
            Some(CODE_LIGHT)
        );
        assert_eq!(
            pick_for_tier(LocalSurface::Code, LocalTier::Standard, &all),
            Some(CODE_STANDARD)
        );
        assert_eq!(
            pick_for_tier(
                LocalSurface::Chat,
                LocalTier::Light,
                &[CODE_LIGHT, CODE_STANDARD]
            ),
            Some(CODE_LIGHT)
        );
        assert_eq!(
            pick_for_tier(
                LocalSurface::Code,
                LocalTier::Light,
                &[CHAT_LIGHT, CHAT_STANDARD]
            ),
            None
        );
    }

    #[test]
    fn chat_local_hot_swaps_light_to_standard_and_back_and_prefers_a_general_model() {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let reg = catalog_registry(true, true);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let mut gate = LocalGate::now(false, false, false);
        gate.offline = true;
        gate.offline_switch = true;

        // Turn 1: casual prompt -> Light non-coding local model.
        let inp1 = base_input("chat:default", false, "hi there", 0.2, gate.clone());
        let r1 = Router::choose(&inp1, &reg, &profiles, &table, 10);
        assert_eq!(
            (r1.provider.as_str(), r1.model.as_str()),
            ("local", CHAT_LIGHT)
        );
        assert!(
            r1.rule_ids.contains(&"local:ladder:light".into()),
            "{:?}",
            r1.rule_ids
        );

        // Turn 2: harder reasoning prompt -> hot-swap up to Standard non-coding local model.
        let mut inp2 = base_input(
            "chat:default",
            false,
            "Explain the trade-offs between Raft consensus and Paxos in distributed storage systems.",
            0.85,
            gate.clone(),
        );
        inp2.steer = ladder::Steer::Harder;
        let r2 = Router::choose(&inp2, &reg, &profiles, &table, 20);
        assert_eq!(
            (r2.provider.as_str(), r2.model.as_str()),
            ("local", CHAT_STANDARD)
        );
        assert!(
            r2.rule_ids.contains(&"local:ladder:standard".into()),
            "{:?}",
            r2.rule_ids
        );

        // Turn 3: simple follow-up -> hot-swap back down to Light non-coding local model.
        let inp3 = base_input("chat:default", false, "thanks!", 0.1, gate.clone());
        let r3 = Router::choose(&inp3, &reg, &profiles, &table, 30);
        assert_eq!(
            (r3.provider.as_str(), r3.model.as_str()),
            ("local", CHAT_LIGHT)
        );
        assert!(
            r3.rule_ids.contains(&"local:ladder:light".into()),
            "{:?}",
            r3.rule_ids
        );

        // When ONLY coding local models are installed (and none is currently loaded),
        // Chat starts the light one: nothing better for it is here.
        let coding_only_reg = catalog_registry(false, true);
        let inp4 = base_input("chat:default", false, "hello", 0.2, gate);
        let r4 = Router::choose(&inp4, &coding_only_reg, &profiles, &table, 40);
        assert_eq!(
            (r4.provider.as_str(), r4.model.as_str()),
            ("local", CODE_LIGHT),
            "{r4:?}"
        );
    }

    #[test]
    fn code_local_hot_swaps_coding_light_to_standard_and_back() {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let reg = catalog_registry(true, true);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let mut gate = LocalGate::now(false, false, false);
        gate.offline = true;
        gate.offline_switch = true;

        // Light coding turn.
        let inp1 = base_input(
            "code:edit-small",
            true,
            "rename foo to bar",
            0.2,
            gate.clone(),
        );
        let r1 = Router::choose(&inp1, &reg, &profiles, &table, 10);
        assert_eq!(
            (r1.provider.as_str(), r1.model.as_str()),
            ("local", CODE_LIGHT)
        );
        assert!(
            r1.rule_ids.contains(&"local:ladder:light".into()),
            "{:?}",
            r1.rule_ids
        );

        // Hard coding turn escalates to Standard coding model.
        let mut inp2 = base_input(
            "code:refactor",
            true,
            "Refactor the entire async job scheduler to eliminate deadlocks across workers.",
            0.85,
            gate.clone(),
        );
        inp2.steer = ladder::Steer::Harder;
        let r2 = Router::choose(&inp2, &reg, &profiles, &table, 20);
        assert_eq!(
            (r2.provider.as_str(), r2.model.as_str()),
            ("local", CODE_STANDARD)
        );
        assert!(
            r2.rule_ids.contains(&"local:ladder:standard".into()),
            "{:?}",
            r2.rule_ids
        );

        // Calm follow-up drops back to Light coding model.
        let inp3 = base_input("code:edit-small", true, "fix typo in comment", 0.15, gate);
        let r3 = Router::choose(&inp3, &reg, &profiles, &table, 30);
        assert_eq!(
            (r3.provider.as_str(), r3.model.as_str()),
            ("local", CODE_LIGHT)
        );
        assert!(
            r3.rule_ids.contains(&"local:ladder:light".into()),
            "{:?}",
            r3.rule_ids
        );
    }

    #[test]
    fn loaded_local_model_reused_in_local_only_and_only_code_routes_online_on_mismatch() {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let reg = catalog_registry(true, true);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let gate = LocalGate::now(false, false, false);

        // 1. Local-only mode: Chat reuses an already-loaded coding model instead of swapping.
        let mut chat_local_only = base_input("chat:default", false, "hi", 0.2, gate.clone());
        chat_local_only.local.offline_switch = true;
        chat_local_only.loaded_local_model = Some(CODE_LIGHT);
        let r = Router::choose(&chat_local_only, &reg, &profiles, &table, 10);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("local", CODE_LIGHT)
        );
        assert!(
            r.rule_ids.contains(&"local:reuse_loaded".into()),
            "{:?}",
            r.rule_ids
        );

        // 2. Local-only mode: Code reuses an already-loaded standard chat model.
        let mut code_local_only = base_input("code:edit-small", true, "fix bug", 0.2, gate.clone());
        code_local_only.local.offline_switch = true;
        code_local_only.loaded_local_model = Some(CHAT_STANDARD);
        let r = Router::choose(&code_local_only, &reg, &profiles, &table, 20);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("local", CHAT_STANDARD)
        );
        assert!(
            r.rule_ids.contains(&"local:reuse_loaded".into()),
            "{:?}",
            r.rule_ids
        );

        // 3. NOT local-only mode: standard chat model loaded -> Code uses online model.
        let mut code_mismatch = base_input("code:edit-small", true, "fix bug", 0.2, gate.clone());
        code_mismatch.local.offline_switch = false;
        code_mismatch.loaded_local_model = Some(CHAT_STANDARD);
        let r = Router::choose(&code_mismatch, &reg, &profiles, &table, 30);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("xai", CLOUD_MODEL)
        );
        assert!(
            r.rule_ids.contains(&"local:loaded_mismatch_online".into()),
            "{:?}",
            r.rule_ids
        );

        // 4. NOT local-only mode: a loaded coding model never sends Chat online.
        let mut chat_mismatch = base_input("chat:default", false, "hi", 0.2, gate);
        chat_mismatch.local.offline_switch = false;
        chat_mismatch.chat_online_first = true;
        chat_mismatch.local_warm = true;
        chat_mismatch.loaded_local_model = Some(CODE_STANDARD);
        chat_mismatch.light_chat = true;
        chat_mismatch.stage = Some(super::super::stages::Verdict {
            side: super::super::stages::Side::Local,
            reason: super::super::stages::Reason::Fits,
        });
        let r = Router::choose(&chat_mismatch, &reg, &profiles, &table, 40);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("local", CODE_STANDARD)
        );
        assert!(
            !r.rule_ids.contains(&"local:loaded_mismatch_online".into()),
            "{:?}",
            r.rule_ids
        );
    }

    #[test]
    fn light_chat_uses_the_loaded_chat_model_and_never_swaps() {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let reg = catalog_registry(true, true);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let light = |loaded: Option<&'static str>| {
            let mut inp = base_input(
                "chat:default",
                false,
                "hi",
                0.1,
                LocalGate::now(false, false, false),
            );
            inp.light_chat = true;
            inp.ask_kind = Some(super::super::ask::AskKind::Greeting);
            inp.local_warm = true;
            inp.loaded_local_model = loaded;
            inp.size = Some(super::super::sizing::SizeEstimate {
                size: super::super::sizing::TaskSize::Tiny,
                ..Default::default()
            });
            inp
        };
        // The standard chat model is loaded: "hi" stays on it, not the light one.
        let r = Router::choose(&light(Some(CHAT_STANDARD)), &reg, &profiles, &table, 10);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("local", CHAT_STANDARD)
        );
        assert!(
            r.rule_ids.contains(&"route:light_chat_local".into()),
            "{:?}",
            r.rule_ids
        );
        // Nothing loaded: online, no load.
        let r = Router::choose(&light(None), &reg, &profiles, &table, 20);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("xai", CLOUD_MODEL)
        );
        assert!(
            r.rule_ids.contains(&"route:light_chat_online".into()),
            "{:?}",
            r.rule_ids
        );
        // A cloud model the user named wins over the loaded device model.
        let mut named = light(Some(CHAT_STANDARD));
        named.named_model = Some(CLOUD_MODEL);
        let r = Router::choose(&named, &reg, &profiles, &table, 30);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("xai", CLOUD_MODEL)
        );
    }

    #[test]
    fn online_only_asks_skip_the_fleet_gpu() {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let reg = catalog_registry(true, true);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let mut inp = base_input(
            "chat:default",
            false,
            "What are the patch notes for today's update?",
            0.4,
            LocalGate::now(false, false, false),
        );
        inp.ask_kind = Some(super::super::ask::AskKind::Research);
        inp.fleet_gpu_available = true;
        let r = Router::choose(&inp, &reg, &profiles, &table, 10);
        assert_eq!(
            (r.provider.as_str(), r.model.as_str()),
            ("xai", CLOUD_MODEL),
            "{:?}",
            r.rule_ids
        );
        assert!(
            r.rule_ids.contains(&"route:research_online".into()),
            "{:?}",
            r.rule_ids
        );
    }

    #[test]
    fn non_coding_only_guard_excludes_coding_catalog_models_in_local_swap() {
        assert!(!local_swap::non_coding_only());
        {
            let _g = local_swap::NonCodingOnlyGuard::arm(true);
            assert!(local_swap::non_coding_only());
        }
        assert!(!local_swap::non_coding_only());
    }

    #[test]
    fn local_source_lists_installed_catalog_models_so_ladder_picks_are_reachable() {
        let dir = crate::harness::test_dir("ladder-local-source");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();

        for id in [CHAT_LIGHT, CHAT_STANDARD, CODE_LIGHT, CODE_STANDARD] {
            let m = nyx_core::local_setup::model_by_id(id).unwrap();
            let p = nyx_core::model_download::final_path(&models, m);
            std::fs::write(&p, b"gguf").unwrap();
        }

        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let listing = local::LocalSource.fetch().expect("LocalSource fetch");
        let ids: Vec<&str> = listing.models.iter().map(|m| m.id.as_str()).collect();
        for expected in [
            "local:small",
            "local:tiny",
            CHAT_LIGHT,
            CHAT_STANDARD,
            CODE_LIGHT,
            CODE_STANDARD,
        ] {
            assert!(ids.contains(&expected), "missing {expected} in {ids:?}");
        }

        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        reg.apply_refresh(&[listing], &[], 1);
        let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
        let table = RoutingTable::default();
        let mut gate = LocalGate::now(false, false, false);
        gate.offline = true;
        gate.offline_switch = true;

        let chat_light = Router::choose(
            &base_input("chat:default", false, "hi", 0.2, gate.clone()),
            &reg,
            &profiles,
            &table,
            10,
        );
        assert_eq!(chat_light.model, CHAT_LIGHT);

        let mut hard_code = base_input(
            "code:refactor",
            true,
            "Refactor the distributed task scheduler to eliminate worker deadlocks across shards.",
            0.85,
            gate,
        );
        hard_code.steer = ladder::Steer::Harder;
        let code_std = Router::choose(&hard_code, &reg, &profiles, &table, 20);
        assert_eq!(code_std.model, CODE_STANDARD);

        let _ = std::fs::remove_dir_all(&dir);
    }

    const QWEN4_UNRESTRICTED: &str = "qwen4-35b-a3b-uncensored-q4_k_m";

    fn install(models: &Path, id: &str) {
        let m = nyx_core::local_setup::model_by_id(id).unwrap();
        if !m.shards.is_empty() {
            for s in m.shards {
                std::fs::File::create(models.join(s.file))
                    .unwrap()
                    .set_len(s.bytes)
                    .unwrap();
            }
        } else {
            std::fs::write(nyx_core::model_download::final_path(models, m), b"gguf").unwrap();
        }
        for p in m.parts {
            std::fs::File::create(models.join(p.file))
                .unwrap()
                .set_len(p.bytes)
                .unwrap();
        }
    }

    fn listed_ids() -> Vec<String> {
        let _on = local::ForceOn::with(Some(Arc::new(FakeRt)));
        let listing = local::LocalSource.fetch().expect("LocalSource fetch");
        listing.models.iter().map(|m| m.id.clone()).collect()
    }

    #[test]
    fn qwen4_joins_the_ladder_once_downloaded_and_the_unrestricted_build_only_when_opted_in() {
        let dir = crate::harness::test_dir("ladder-qwen4");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        for id in [CHAT_LIGHT, CHAT_STANDARD] {
            install(&models, id);
        }

        let ids = listed_ids();
        assert!(!ids.iter().any(|i| i.starts_with("qwen4-")), "{ids:?}");
        assert!(
            nyx_core::local_setup::model_by_id("qwen3.8-flash-next-abliterated-iq4_xs").is_none()
        );

        install(&models, QWEN4_UNRESTRICTED);
        let ids = listed_ids();
        assert!(ids.iter().any(|i| i == QWEN4_UNRESTRICTED), "{ids:?}");

        let cands = [CHAT_LIGHT, CHAT_STANDARD, QWEN4_UNRESTRICTED];
        assert_eq!(
            pick_for_tier(LocalSurface::Chat, LocalTier::Light, &cands),
            Some(CHAT_LIGHT)
        );
        assert_eq!(
            pick_for_tier(LocalSurface::Chat, LocalTier::Standard, &cands),
            Some(QWEN4_UNRESTRICTED)
        );
        assert!(!fits_surface(LocalSurface::Code, QWEN4_UNRESTRICTED));
        assert!(!fits_surface(LocalSurface::Chat, "qwen4-35b-a3b-mtp"));
        assert!(nyx_core::local_setup::model_by_id("qwen4-35b-a3b-q4_k_m").is_none());
        assert!(nyx_core::local_setup::model_by_id("qwen4-35b-a3b-mmproj").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn coding_tool_standing_skips_qwen4_and_avoids_gemma4_as_default() {
        use nyx_core::local_facts::ToolStanding;
        assert_eq!(
            coding_tool_standing("qwen4-35b-a3b-uncensored-q4_k_m", None),
            ToolStanding::Held
        );
        assert_eq!(
            coding_tool_standing("qwen4-35b-a3b-q4_k_m", None),
            ToolStanding::Held
        );
        assert_eq!(
            coding_tool_standing("gemma-4-26b-a4b-it-abliterated-q4_k", None),
            ToolStanding::NotDefault
        );
        assert_eq!(
            coding_tool_standing("devstral-small2-24b-q4_k_m", None),
            ToolStanding::Clear
        );
        let cands = [
            "qwen4-35b-a3b-uncensored-q4_k_m",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            "devstral-small2-24b-q4_k_m",
        ];
        assert_eq!(
            pick_for_tier_with_build(LocalSurface::Code, LocalTier::Standard, &cands, None),
            Some("devstral-small2-24b-q4_k_m")
        );
        assert_eq!(
            pick_for_tier_with_build(
                LocalSurface::Code,
                LocalTier::Standard,
                &["qwen4-35b-a3b-uncensored-q4_k_m"],
                None
            ),
            None
        );
    }

    #[test]
    fn reasoning_locals_are_not_casual_and_light_pick_prefers_fast_chat() {
        assert!(is_reasoning_local(REASON_8B));
        assert!(!fits_casual(REASON_8B));
        assert!(fits_casual(CHAT_LIGHT));
        assert!(!is_reasoning_local(CHAT_LIGHT));
        // A coder is still "casual-capable" (warm reuse) but never preferred
        // over an everyday chat model on a cold pick.
        assert!(fits_casual(CODE_LIGHT));
        assert!(fits_casual("qwen2.5-coder-7b-instruct-q4_k_m"));

        let pool = [CHAT_LIGHT, REASON_8B, CHAT_STANDARD, CODE_LIGHT];
        assert_eq!(
            pick_for_tier(LocalSurface::Chat, LocalTier::Light, &pool),
            Some(CHAT_LIGHT),
            "Light casual must not pick the reasoning variant"
        );
        assert_eq!(
            pick_fastest_casual(&pool),
            Some(CHAT_LIGHT),
            "fastest casual is the everyday chat model, not the reasoner or coder"
        );
        // Only a reasoner or coder installed: still answers rather than pausing.
        assert_eq!(pick_fastest_casual(&[REASON_8B]), Some(REASON_8B));
        assert_eq!(pick_fastest_casual(&[CODE_LIGHT]), Some(CODE_LIGHT));
    }

    #[test]
    fn ac8_cold_casual_picks_by_measured_speed_then_catalog_prior_and_fit() {
        clear_measured_tps();
        // Catalog prior alone: the smaller everyday chat model outranks the
        // larger one on tok/s prior + footprint (no hardcoded winner id in
        // the picker — only fixture ids in this test).
        let by_catalog = pick_fastest_casual(&[CHAT_STANDARD, CHAT_LIGHT]);
        assert_eq!(
            by_catalog,
            Some(CHAT_LIGHT),
            "catalog prior + fit picks the faster small chat model"
        );
        assert_eq!(
            pick_fastest_casual(&[CHAT_LIGHT, CHAT_STANDARD]),
            Some(CHAT_LIGHT),
            "order of candidates must not matter"
        );

        // Measured tok/s overrides catalog: the larger model "measures" faster.
        note_measured_tps(CHAT_STANDARD, 120.0);
        note_measured_tps(CHAT_LIGHT, 20.0);
        assert_eq!(
            pick_fastest_casual(&[CHAT_LIGHT, CHAT_STANDARD]),
            Some(CHAT_STANDARD),
            "measured speed beats catalog prior"
        );
        clear_measured_tps();
        // Reasoners still lose to chat-capable everyday models.
        note_measured_tps(REASON_8B, 999.0);
        assert_eq!(
            pick_fastest_casual(&[REASON_8B, CHAT_LIGHT]),
            Some(CHAT_LIGHT),
            "fit (non-reasoner) still beats a fast reasoner"
        );
        clear_measured_tps();
    }
}
