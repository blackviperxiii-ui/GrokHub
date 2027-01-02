//! The model card fill: day-one priors for the models the router weighs,
//! from the built-in profiles ([`super::builtin`], `data/model_profiles.toml`).
//! Every profiled model gets its purpose (roles), capability priors,
//! intelligence tier and, where its listing names none, its prices,
//! window, modalities and tool support, so a model is routable on its
//! merits from the first refresh. A listing wins ([`fill`] only fills
//! fields still unknown) except the fields a profile pins, and live
//! measurement replaces priors as it accrues.
//!
//! Prices are USD cents per 100M tokens, the unit xAI reports ($2 per
//! 1M is 20_000).

use super::builtin::{self, Profile};
use super::record::{route_for, ModelCard, ModelMeta, Prices, SourceKind};
use super::search_scores;

/// Fill `a` from `b` when `a` is unknown, or always when the field is pinned.
fn take<T: Clone>(a: &mut Option<T>, b: &Option<T>, pinned: bool) {
    if b.is_some() && (a.is_none() || pinned) {
        a.clone_from(b);
    }
}

/// Fill a refreshed row from its profile: stamp its route from its
/// sources, then fill every still-unknown price, window, modality and
/// card field. A listing's own figures stay, except pinned ones.
pub fn fill(meta: &mut ModelMeta, sources: &[SourceKind]) {
    if meta.card.route.is_none() {
        meta.card.route = Some(route_for(&meta.id, sources));
    }
    let grok5 = super::grok5::is_row(meta);
    let Some(p) = builtin::get(if grok5 { super::grok5::ID } else { &meta.id }) else {
        return;
    };
    let xai_api_placeholder = sources.contains(&SourceKind::XaiApi) && meta.is_placeholder();
    fill_from(
        meta,
        &p,
        sources.contains(&SourceKind::ChatGptPlan),
        xai_api_placeholder,
    );
    if grok5 && !xai_api_placeholder {
        // xAI's listing names no output limit; the published one stands in.
        take(&mut meta.max_output, &p.max_output, false);
        // A capability the listing turns off takes its prior with it.
        if meta.tool_calling == Some(false) {
            meta.card.caps.tools = Some(0);
        }
        if meta
            .input_modalities
            .as_ref()
            .is_some_and(|m| !m.iter().any(|x| x.eq_ignore_ascii_case("image")))
        {
            meta.card.caps.vision = Some(0);
        }
    }
}

fn fill_from(meta: &mut ModelMeta, p: &Profile, plan_included: bool, xai_api_placeholder: bool) {
    // Direct xAI prices and windows come in whole from the xAI API
    // listing, or from `seed` when only Grok Build lists the model: a row
    // never mixes the two, and an API row with neither stays a
    // placeholder (a ghost). Every other provider's listing gets its gaps
    // filled.
    let direct_xai = p.provider.as_deref() == Some("xai");
    let pin = |f: &str| p.pins(f);
    let fills = |f: &str| pin(f) || !direct_xai;
    let pr = &mut meta.prices;
    // ChatGPT plan tokens are included: never fill paid list prices onto a $0 row.
    if !plan_included && fills("prompt") {
        take(&mut pr.prompt, &p.prompt, pin("prompt"));
    }
    if !plan_included && fills("cached") {
        take(&mut pr.cached, &p.cached, pin("cached"));
    }
    if !plan_included && fills("cache_write") {
        take(&mut pr.cache_write, &p.cache_write, pin("cache_write"));
    }
    if !plan_included && fills("completion") {
        take(&mut pr.completion, &p.completion, pin("completion"));
    }
    if !plan_included && fills("prompt_long") {
        take(&mut pr.prompt_long, &p.prompt_long, pin("prompt_long"));
    }
    if !plan_included && fills("completion_long") {
        take(
            &mut pr.completion_long,
            &p.completion_long,
            pin("completion_long"),
        );
    }
    if !plan_included && fills("long_threshold") {
        take(
            &mut pr.long_context_threshold,
            &p.long_threshold,
            pin("long_threshold"),
        );
    }
    if fills("context") {
        take(&mut meta.context_length, &p.context, pin("context"));
    }
    if fills("max_output") {
        take(&mut meta.max_output, &p.max_output, pin("max_output"));
    }
    take(&mut meta.input_modalities, &p.input, pin("input"));
    take(&mut meta.output_modalities, &p.output, pin("output"));
    take(&mut meta.tool_calling, &p.tools, pin("tools"));
    take(
        &mut meta.structured_output,
        &p.structured,
        pin("structured"),
    );
    take(&mut meta.reasoning, &p.reasoning, pin("reasoning"));
    // Profile efforts would hide an xAI API ghost: a listing with no prices,
    // context or efforts stays a placeholder.
    if !xai_api_placeholder {
        take(&mut meta.efforts, &p.efforts, pin("efforts"));
        take(
            &mut meta.default_effort,
            &p.default_effort,
            pin("default_effort"),
        );
    }
    let card = p.card();
    if pin("caps") {
        meta.card.caps = card.caps;
    }
    if pin("roles") {
        meta.card.roles.clone_from(&card.roles);
    }
    if pin("best_for") {
        meta.card.best_for.clone_from(&card.best_for);
    }
    if pin("avoid_for") {
        meta.card.avoid_for.clone_from(&card.avoid_for);
    }
    take(
        &mut meta.card.speed_tier,
        &card.speed_tier,
        pin("speed_tier"),
    );
    take(
        &mut meta.card.cost_efficiency,
        &card.cost_efficiency,
        pin("cost_efficiency"),
    );
    take(
        &mut meta.card.tool_reliability,
        &card.tool_reliability,
        pin("tool_reliability"),
    );
    take(&mut meta.card.why, &card.why, pin("why"));
    take(
        &mut meta.card.uncensored,
        &card.uncensored,
        pin("uncensored"),
    );
    take(
        &mut meta.card.data_policy.trains,
        &card.data_policy.trains,
        pin("trains"),
    );
    take(
        &mut meta.card.data_policy.retains,
        &card.data_policy.retains,
        pin("retains"),
    );
    take(
        &mut meta.card.data_policy.moderated,
        &card.data_policy.moderated,
        pin("moderated"),
    );
    take(&mut meta.card.expires, &card.expires, pin("expires"));
    take(
        &mut meta.card.gone_since,
        &card.gone_since,
        pin("gone_since"),
    );
    take(&mut meta.card.hosts, &card.hosts, pin("hosts"));
    take(&mut meta.card.speed_tps, &card.speed_tps, pin("speed_tps"));
    take(
        &mut meta.card.intelligence,
        &card.intelligence,
        pin("intelligence"),
    );
    take(&mut meta.card.tier, &card.tier, pin("tier"));
    let prob_pinned = pin("probation");
    meta.card.merge_from(&card);
    if prob_pinned {
        meta.card.probation = card.probation;
    }
    // Sourced search scores fill only when listing/pin/profile left search unknown.
    search_scores::fill_search(&mut meta.card.caps.search, &meta.id);
}

/// The profile's card for a registry id, before any fill: a test and
/// diagnostics view of the profiles themselves.
pub fn bundled_card(id: &str) -> Option<ModelCard> {
    builtin::get(id).map(|p| p.card())
}

/// The profile's prices for a registry id, before any fill.
pub fn bundled_prices(id: &str) -> Option<Prices> {
    builtin::get(id).map(|p| p.prices())
}

#[cfg(test)]
mod tests {
    use super::super::record::Route;
    use super::*;

    #[test]
    fn claude_rows_carry_list_prices_and_a_cache_write_rate() {
        // Anthropic's own hyphen id, the dotted id and OpenRouter's wire
        // id all land on the same row.
        for id in [
            "anthropic/claude-sonnet-5-5",
            "anthropic/claude-sonnet-5.5",
            "openrouter/anthropic/claude-sonnet-5.5",
        ] {
            let p = bundled_prices(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(
                (p.prompt, p.cached, p.cache_write, p.completion),
                (Some(20_000), Some(1_000), Some(25_000), Some(100_000)),
                "{id}"
            );
            assert_eq!(p.cache_write_at(1_000), Some(25_000));
        }
        let haiku = bundled_prices("anthropic/claude-haiku-5.5").unwrap();
        assert_eq!(
            (haiku.prompt, haiku.cache_write, haiku.completion),
            (Some(1_000), Some(1_250), Some(5_000))
        );
        let opus = bundled_prices("anthropic/claude-opus-5.5").unwrap();
        assert_eq!(
            (opus.prompt, opus.cached, opus.completion),
            (Some(40_000), Some(2_000), Some(200_000))
        );
        // Haiku's long-prompt step: 5x past 100k tokens, cache reads too.
        assert_eq!(haiku.rates_at(100_000), Some((5_000, 500, 25_000)));
        let fable = bundled_prices("anthropic/claude-fable-5-2").unwrap();
        assert_eq!((fable.prompt, fable.cached), (Some(80_000), Some(2_000)));
        assert_eq!(bundled_prices("anthropic/claude-sonnet-4"), None);
    }

    #[test]
    fn fill_gives_claude_5_6_its_prices_and_beats_a_strict_schema_claim() {
        for (id, prompt, completion) in [
            ("anthropic/claude-opus-5-6", 40_000, 200_000),
            ("anthropic/claude-sonnet-5-6", 20_000, 100_000),
        ] {
            let mut meta = ModelMeta::bare(id);
            // The listing claims structured outputs; the pinned profile wins.
            meta.structured_output = Some(true);
            fill(&mut meta, &[SourceKind::Anthropic]);
            assert_eq!(meta.card.route, Some(Route::Anthropic), "{id}");
            assert_eq!(
                (meta.prices.prompt, meta.prices.completion),
                (Some(prompt), Some(completion)),
                "{id}"
            );
            assert_eq!(
                (meta.context_length, meta.max_output),
                (Some(1_000_000), Some(128_000)),
                "{id}"
            );
            assert_eq!(meta.structured_output, Some(false), "{id}");
        }
    }

    #[test]
    fn fill_gives_an_anthropic_row_prices_a_window_and_the_anthropic_route() {
        let mut meta = ModelMeta::bare("anthropic/claude-sonnet-5.5");
        fill(&mut meta, &[SourceKind::Anthropic]);
        assert_eq!(meta.card.route, Some(Route::Anthropic));
        assert_eq!(meta.prices.completion_at(10_000), Some(100_000));
        assert_eq!(
            (meta.context_length, meta.max_output),
            (Some(1_000_000), Some(128_000))
        );
        assert_eq!(meta.card.caps.code, Some(98));
        assert!(meta.card.roles.iter().any(|r| r == "hard_code"));
        assert_eq!(meta.card.intelligence, Some(54));
        assert_eq!(meta.tool_calling, Some(true));
    }

    #[test]
    fn a_grok_build_row_gets_modalities_and_tools_but_api_prices_never_mix() {
        let mut gb = ModelMeta::bare("grok-4.7");
        fill(&mut gb, &[SourceKind::GrokBuild]);
        assert_eq!(
            gb.input_modalities.as_deref(),
            Some(&["text".to_string(), "image".to_string()][..])
        );
        assert_eq!(
            (gb.tool_calling, gb.structured_output),
            (Some(true), Some(true))
        );
        assert_eq!(
            gb.prices.cached, None,
            "xAI prices come from seed, not the card"
        );
        assert_eq!(
            gb.efforts.as_deref(),
            Some(
                &[
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string()
                ][..]
            ),
            "a missing listing effort menu fills from the profile"
        );
        let mut api = ModelMeta {
            id: "grok-4.7".into(),
            prices: Prices {
                prompt: Some(30_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        fill(&mut api, &[SourceKind::XaiApi]);
        assert_eq!(
            api.prices,
            Prices {
                prompt: Some(30_000),
                ..Prices::default()
            }
        );
    }

    #[test]
    fn a_pinned_field_beats_the_listing() {
        let mut p = builtin::get("openrouter/deepseek/deepseek-v4.1-flash-1214").unwrap();
        p.pin = vec!["prompt".into(), "roles".into()];
        let mut meta = ModelMeta {
            id: "openrouter/deepseek/deepseek-v4.1-flash-1214".into(),
            prices: Prices {
                prompt: Some(9_999),
                completion: Some(7_777),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        meta.card.roles = vec!["something_else".into()];
        fill_from(&mut meta, &p, false, false);
        // The weekly profile refresh moves this price, so read it from the profile.
        assert!(p.prompt.is_some_and(|v| v != 9_999));
        assert_eq!(meta.prices.prompt, p.prompt, "pinned");
        assert_eq!(
            meta.prices.completion,
            Some(7_777),
            "not pinned: the listing stays"
        );
        assert_eq!(
            meta.card.roles,
            vec!["bulk", "cheap", "cheap_code", "long_context"]
        );
    }

    #[test]
    fn fill_stamps_free_and_paid_openrouter_routes_from_the_id() {
        let mut free = ModelMeta::bare("openrouter/nvidia/nemotron-3.5-super-vl:free");
        fill(&mut free, &[SourceKind::OpenAiCompatible]);
        assert_eq!(free.card.route, Some(Route::OpenRouterFree));
        assert_eq!(free.card.speed_tps, Some(96));
        assert_eq!(free.card.data_policy.trains, Some(true));
        let mut paid = ModelMeta::bare("openrouter/deepseek/deepseek-v4.1-flash-1214");
        fill(&mut paid, &[SourceKind::OpenAiCompatible]);
        assert_eq!(paid.card.route, Some(Route::OpenRouterPaid));
        assert_eq!(paid.card.hosts, None);
        assert_eq!(paid.prices.prompt, Some(200));
        let mut local = ModelMeta::bare("local:gemma-4-31b");
        fill(&mut local, &[SourceKind::Local]);
        assert_eq!(local.card.route, Some(Route::Local));
        let mut xai = ModelMeta::bare("grok-4.7-0414");
        fill(&mut xai, &[SourceKind::XaiApi, SourceKind::GrokBuild]);
        assert_eq!(xai.card.route, Some(Route::Xai));
        assert!(xai.card.roles.iter().any(|r| r == "failover_first"));
    }

    #[test]
    fn new_cloud_profiles_fill_paid_routing_without_overriding_listed_prices() {
        for (id, in_price, out_price, cached, modes, thinking_off, best_for) in [
            (
                "openrouter/deepseek/deepseek-v4.1-flash-1214",
                200,
                1_000,
                180,
                vec!["text", "image"],
                true,
                "bulk",
            ),
            (
                "openrouter/minimax/minimax-m4",
                8_000,
                31_000,
                500,
                vec!["text", "image", "video"],
                false,
                "hard_code",
            ),
        ] {
            let mut meta = ModelMeta::bare(id);
            fill(&mut meta, &[SourceKind::OpenAiCompatible]);
            assert_eq!(meta.card.route, Some(Route::OpenRouterPaid));
            assert_eq!(meta.prices.prompt, Some(in_price));
            assert_eq!(meta.prices.completion, Some(out_price));
            assert_eq!(meta.prices.cached, Some(cached));
            assert_eq!(meta.input_modalities.as_ref().unwrap(), &modes);
            assert_eq!(meta.context_length, Some(1_048_576));
            assert_eq!(meta.max_output, Some(943_718));
            assert_eq!(meta.tool_calling, Some(true));
            assert_eq!(meta.reasoning, Some(true));
            assert!(meta.card.best_for.iter().any(|task| task == best_for));
            assert_eq!(builtin::get(id).unwrap().thinking_off, Some(thinking_off));
            meta.prices.prompt = Some(123);
            fill(&mut meta, &[SourceKind::OpenAiCompatible]);
            assert_eq!(meta.prices.prompt, Some(123), "live listing wins");
        }
    }

    #[test]
    fn fill_never_overwrites_what_a_listing_said() {
        let mut meta = ModelMeta {
            id: "openrouter/anthropic/claude-sonnet-5.5".into(),
            context_length: Some(200_000),
            prices: Prices {
                prompt: Some(21_000),
                completion: Some(99_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        fill(&mut meta, &[SourceKind::OpenAiCompatible]);
        assert_eq!(
            (
                meta.prices.prompt,
                meta.prices.completion,
                meta.context_length
            ),
            (Some(21_000), Some(99_000), Some(200_000)),
            "the listing's own figures stay"
        );
        // What the listing left out still fills: the write rate and caps.
        assert_eq!(meta.prices.cache_write, Some(25_000));
        assert_eq!(meta.card.caps.code, Some(98));
    }

    #[test]
    fn the_free_roster_and_probation_rows_are_in_the_table() {
        let flint = bundled_card("openrouter/recursive/flint-v1.1:free").unwrap();
        assert_eq!(
            (flint.data_policy.trains, flint.data_policy.retains),
            (Some(false), Some(true)),
        );
        let particle = bundled_card("openrouter/particle-ai/particle-1:free").unwrap();
        assert_eq!(particle.data_policy.trains, Some(true));
        assert!(
            !bundled_card("openrouter/z-ai/glm-5.3:free")
                .unwrap()
                .probation,
            "the first free model serves no tryout"
        );
        assert!(
            bundled_card("openrouter/liquid/lfm-3-1.7b:free")
                .unwrap()
                .probation
        );
        // Retired free models read nothing, and never the paid model's row.
        for id in [
            "openrouter/cohere/north-mini-code:free",
            "openrouter/thinkingmachines/inkling:free",
            "openrouter/poolside/laguna-s-2.1:free",
            "openrouter/nvidia/nemotron-3-super-120b-a12b:free",
            "openrouter/stealth/crouton-alpha:free",
        ] {
            assert_eq!(bundled_card(id), None, "{id}");
        }
        assert_eq!(bundled_card("openrouter/openrouter/auto"), None);
        assert_eq!(bundled_card("grok-4.7-fast"), None);
    }

    #[test]
    fn search_scores_fill_when_unknown_and_yield_to_a_listing() {
        let mut bare = ModelMeta::bare("claude-sonnet-5.5");
        fill(&mut bare, &[SourceKind::Anthropic]);
        assert_eq!(bare.card.caps.search, Some(93));

        let mut listed = ModelMeta {
            id: "claude-sonnet-5.5".into(),
            card: ModelCard {
                caps: super::super::record::CapabilityScores {
                    search: Some(11),
                    ..Default::default()
                },
                ..ModelCard::default()
            },
            ..ModelMeta::default()
        };
        fill(&mut listed, &[SourceKind::Anthropic]);
        assert_eq!(listed.card.caps.search, Some(11), "listing wins");

        let mut unknown = ModelMeta::bare("acme/no-search-row");
        fill(&mut unknown, &[SourceKind::OpenAiCompatible]);
        assert_eq!(unknown.card.caps.search, None);
    }

    #[test]
    fn pinned_card_fields_and_probation_false_override_existing_values() {
        let mut meta = ModelMeta {
            id: "acme/pinned-card".into(),
            card: ModelCard {
                data_policy: super::super::record::DataPolicy {
                    trains: Some(true),
                    retains: Some(true),
                    moderated: Some(false),
                },
                expires: Some("2025-01-01".into()),
                hosts: Some(2),
                probation: true,
                speed_tps: Some(50),
                intelligence: Some(40),
                tier: Some("paid".into()),
                ..ModelCard::default()
            },
            ..ModelMeta::default()
        };
        let profile = Profile {
            key: "acme/pinned-card".into(),
            trains: Some(false),
            retains: Some(false),
            moderated: Some(true),
            expires: Some("2027-01-01".into()),
            hosts: Some(5),
            probation: Some(false),
            speed_tps: Some(200),
            intelligence: Some(85),
            tier: Some("workhorse".into()),
            pin: vec![
                "trains".into(),
                "retains".into(),
                "moderated".into(),
                "expires".into(),
                "hosts".into(),
                "probation".into(),
                "speed_tps".into(),
                "intelligence".into(),
                "tier".into(),
            ],
            ..Profile::default()
        };
        fill_from(&mut meta, &profile, false, false);
        assert_eq!(meta.card.data_policy.trains, Some(false));
        assert_eq!(meta.card.data_policy.retains, Some(false));
        assert_eq!(meta.card.data_policy.moderated, Some(true));
        assert_eq!(meta.card.expires.as_deref(), Some("2027-01-01"));
        assert_eq!(meta.card.hosts, Some(5));
        assert!(!meta.card.probation);
        assert_eq!(meta.card.speed_tps, Some(200));
        assert_eq!(meta.card.intelligence, Some(85));
        assert_eq!(meta.card.tier.as_deref(), Some("workhorse"));
    }

    #[test]
    fn openai_listing_still_fills_paid_prices() {
        let mut meta = ModelMeta::bare("openai/gpt-6.1-sol");
        fill(&mut meta, &[SourceKind::OpenAiCompatible]);
        assert!(
            meta.prices.prompt.is_some_and(|p| p > 0),
            "direct OpenAI rows keep list prices: {:?}",
            meta.prices.prompt
        );
        assert!(meta.prices.completion.is_some_and(|p| p > 0));
    }

    #[test]
    fn xai_api_placeholder_stays_empty_of_profile_efforts() {
        let mut meta = ModelMeta::bare("grok-4.7");
        fill(&mut meta, &[SourceKind::XaiApi]);
        assert!(meta.is_placeholder());
        assert_eq!(meta.efforts, None);
        assert_eq!(meta.reasoning, Some(true));
    }

    #[test]
    fn chatgpt_plan_fill_keeps_zero_prices_and_openai_priors() {
        let mut meta = ModelMeta::bare("chatgpt/gpt-6.1-sol");
        meta.prices = Prices {
            prompt: Some(0),
            completion: Some(0),
            ..Prices::default()
        };
        fill(&mut meta, &[SourceKind::ChatGptPlan]);
        assert_eq!(meta.prices.prompt, Some(0));
        assert_eq!(meta.prices.completion, Some(0));
        assert_eq!(meta.prices.cached, None);
        assert_eq!(meta.reasoning, Some(true));
        assert_eq!(meta.card.tier.as_deref(), Some("frontier"));
        assert_eq!(
            meta.input_modalities.as_deref(),
            Some(&["file".to_string(), "image".to_string(), "text".to_string()][..])
        );
    }

    #[test]
    fn gone_since_propagates_to_model_card() {
        let p = Profile {
            key: "v/gone".into(),
            gone_since: Some("2026-11-26".into()),
            ..Profile::default()
        };
        let mut gone = ModelMeta::bare("openrouter/v/gone");
        fill_from(&mut gone, &p, false, false);
        assert_eq!(gone.card.gone_since.as_deref(), Some("2026-11-26"));
        let mut live = ModelMeta::bare("grok-4.7");
        fill(&mut live, &[SourceKind::XaiApi]);
        assert_eq!(live.card.gone_since, None);
    }
}
