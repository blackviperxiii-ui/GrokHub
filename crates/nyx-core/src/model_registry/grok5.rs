//! Grok 5 beta: its id, the aliases and efforts the account's own xAI
//! listing gives it, how efforts map onto its menu, and whether this
//! account may use it. Its profile row is `data/model_profiles_grok5.toml`.

use std::sync::RwLock;

use super::health::{CallStatus, Observation};
use super::profile::clamp_effort;
use super::record::{ModelMeta, ModelRecord, ModelState, Prices, Route, SourceKind};
use super::{builtin, Registry, RegistryEvent};

pub const ID: &str = "grok-5-beta";
pub const NAME: &str = "Grok 5 (beta)";
/// The published effort menu, lowest first.
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "max"];
pub const NO_ACCESS: &str = "Grok 5 beta isn't available on this account.";
pub const SIGN_IN: &str = "Sign in with Grok to check Grok 5 access.";

/// What the account's listing said about Grok 5, for callers that hold
/// only an id (the request builder).
struct Listed {
    aliases: Vec<String>,
    efforts: Option<Vec<String>>,
}

static LISTED: RwLock<Listed> = RwLock::new(Listed {
    aliases: Vec::new(),
    efforts: None,
});

/// A direct xAI row that is Grok 5, by its id or by a listed alias.
pub fn is_row(meta: &ModelMeta) -> bool {
    !meta.id.contains('/')
        && std::iter::once(&meta.id)
            .chain(&meta.aliases)
            .any(|a| a.trim().eq_ignore_ascii_case(ID))
}

/// `grok-5-beta`, or an alias the account's xAI listing gave it.
pub fn is_grok5(id: &str) -> bool {
    let id = id.trim();
    if id.eq_ignore_ascii_case(ID) {
        return true;
    }
    !id.is_empty()
        && !id.contains('/')
        && LISTED
            .read()
            .is_ok_and(|l| l.aliases.iter().any(|a| a.eq_ignore_ascii_case(id)))
}

/// [`is_grok5`], reading aliases from `reg` itself.
pub fn is_in(reg: &Registry, id: &str) -> bool {
    is_grok5(id) || reg.get(id).is_some_and(|r| is_row(&r.meta))
}

/// Take the listing's word from a loaded or saved registry. A registry
/// with no xAI rows (another folder, a fresh one) changes nothing.
pub(super) fn remember(reg: &Registry) {
    let rec = record(reg).filter(|r| r.absent_since_ms == 0 && !r.sources.is_empty());
    if rec.is_none() && !xai_listed(reg) {
        return;
    }
    let Ok(mut l) = LISTED.write() else {
        return;
    };
    l.aliases = rec
        .map(|r| {
            std::iter::once(&r.meta.id)
                .chain(&r.meta.aliases)
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case(ID))
                .collect()
        })
        .unwrap_or_default();
    l.efforts = rec.and_then(|r| r.meta.efforts.clone());
}

/// Grok 5's record in `reg`, listed or not.
pub fn record(reg: &Registry) -> Option<&ModelRecord> {
    reg.get(ID)
        .or_else(|| reg.models.values().find(|r| is_row(&r.meta)))
}

/// The registry holds an answer from an xAI listing.
pub fn xai_listed(reg: &Registry) -> bool {
    reg.models.values().any(|r| {
        r.absent_since_ms == 0
            && r.sources
                .iter()
                .any(|s| matches!(s, SourceKind::XaiApi | SourceKind::GrokBuild))
    })
}

/// The levels of `menu` a request to Grok 5 may carry: never `none`
/// (reasoning can't be turned off) and never `xhigh` (its top is `max`).
pub fn menu(menu: &[String]) -> Vec<String> {
    menu.iter()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !matches!(m.as_str(), "none" | "xhigh"))
        .collect()
}

/// The published menu.
pub fn published_menu() -> Vec<String> {
    EFFORTS.iter().map(|e| e.to_string()).collect()
}

/// The ladder rung to clamp for Grok 5: `xhigh` asks for its top, `max`.
pub fn ladder_rung<'a>(rung: &'a str, menu: &[String]) -> &'a str {
    if rung.trim().eq_ignore_ascii_case("xhigh")
        && menu.iter().any(|m| m.trim().eq_ignore_ascii_case("max"))
    {
        "max"
    } else {
        rung
    }
}

/// A canonical rung on Grok 5's menu, through [`clamp_effort`].
pub fn clamp(rung: &str, offered: &[String]) -> Option<String> {
    let offered = menu(offered);
    clamp_effort(ladder_rung(rung, &offered), &offered)
}

/// The effort a request to Grok 5 carries. `None` sends no effort, so the
/// API's default (medium) applies: for `none`, for an unknown level, and
/// when the listing offers no efforts.
pub fn wire_effort(effort: &str) -> Option<&'static str> {
    let rung = match crate::chat::parse_reasoning_effort(effort)? {
        "none" => return None,
        other => other,
    };
    let listed = LISTED.read().ok().and_then(|l| l.efforts.clone());
    let picked = clamp(rung, &listed.unwrap_or_else(published_menu))?;
    super::EFFORT_LADDER.iter().copied().find(|e| *e == picked)
}

/// The promotional beta price: half of the published list price.
pub fn beta_prices() -> Option<Prices> {
    let p = builtin::bundled().iter().find(|p| p.key == ID)?.prices();
    let half = |v: Option<u64>| v.map(|v| v / 2);
    Some(Prices {
        prompt: half(p.prompt),
        cached: half(p.cached),
        cache_write: None,
        completion: half(p.completion),
        prompt_long: half(p.prompt_long),
        completion_long: half(p.completion_long),
        long_context_threshold: p.long_context_threshold,
    })
}

/// Grok 5's state for this account. A fresh xAI list without it is
/// `NotInPlan`. `None` while no xAI list has loaded.
pub fn state(reg: &Registry) -> Option<ModelState> {
    match record(reg) {
        Some(rec) if rec.route() == Route::Xai && rec.absent_since_ms == 0 => Some(rec.state),
        Some(rec) if rec.route() == Route::Xai && !rec.sources.is_empty() => {
            Some(ModelState::NotInPlan)
        }
        _ => xai_listed(reg).then_some(ModelState::NotInPlan),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Available,
    Unavailable,
    SignedOut,
    Checking,
}

impl Access {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Unavailable => NO_ACCESS,
            Self::SignedOut => SIGN_IN,
            Self::Available | Self::Checking => "",
        }
    }
}

pub fn access(reg: &Registry, signed_in: bool) -> Access {
    if !signed_in {
        return Access::SignedOut;
    }
    match state(reg) {
        None => Access::Checking,
        // A resting model is still one this account may use.
        Some(s) if s.routable() || s == ModelState::Quarantined => Access::Available,
        Some(_) => Access::Unavailable,
    }
}

/// An error answer saying this team can't use the model. xAI words it as
/// "The model … does not exist or your team … does not have access to it."
pub fn access_denied(http: u16, message: &str) -> bool {
    if !matches!(http, 400 | 403 | 404) {
        return false;
    }
    let m = message.to_ascii_lowercase();
    if [
        "credit",
        "spending limit",
        "billing",
        "quota",
        "safety",
        "moderation",
        "previous_response",
        "previous response",
        "file",
        "tool",
    ]
    .iter()
    .any(|w| m.contains(w))
    {
        return false;
    }
    let about_model = m.contains("model") || m.contains("grok-5") || m.contains("grok 5");
    let refused = [
        "does not have permission",
        "does not have access",
        "doesn't have access",
        "do not have access",
        "don't have access",
        "no access",
        "not available",
        "isn't available",
        "is not enabled",
        "not enabled for",
        "not authorized",
        "not allowed to",
        "access denied",
        "access to the model",
        "access to this model",
        "does not exist",
        "doesn't exist",
        "not found",
        "unknown model",
        "model_not_found",
    ]
    .iter()
    .any(|w| m.contains(w));
    about_model && refused
}

/// A call that found Grok 5 closed to this account. The request builder
/// reports every such refusal as a 404.
pub fn denied_call(meta: &ModelMeta, obs: &Observation) -> bool {
    (is_row(meta) || is_grok5(&obs.model))
        && (obs.status == CallStatus::NoSubscription
            || (obs.status == CallStatus::NotFound && obs.endpoint_ok))
}

/// Take Grok 5 out of routing until the next catalog refresh.
pub fn deny(rec: &mut ModelRecord) {
    rec.state = ModelState::NotInPlan;
    rec.reason = NO_ACCESS.into();
    rec.breaker = Default::default();
    rec.not_found.clear();
}

/// [`deny`] in the saved registry, at once, so the failover that follows
/// the refused call already skips it.
pub fn deny_saved(config_dir: &std::path::Path) {
    let mut reg = super::store::load_registry(config_dir);
    let Some(rec) = reg.models.values_mut().find(|r| is_row(&r.meta)) else {
        return;
    };
    deny(rec);
    let _ = super::store::save_registry(config_dir, &reg);
}

/// [`Registry::fold`], except that a refused Grok 5 call asks for no early
/// refresh: that would put it straight back and refuse again.
pub fn fold(reg: &mut Registry, observations: &[Observation]) -> (Vec<RegistryEvent>, bool) {
    let denied = |o: &Observation| {
        reg.get(&o.model)
            .map_or_else(|| is_grok5(&o.model), |r| denied_call(&r.meta, o))
            && (o.status == CallStatus::NotFound || o.status == CallStatus::NoSubscription)
    };
    if !observations.iter().any(denied) {
        return reg.fold(observations);
    }
    let signal = observations
        .iter()
        .any(|o| o.status == CallStatus::NotFound && !denied(o));
    let (events, _) = reg.fold(observations);
    let redirected = observations.iter().any(|o| {
        reg.get(&o.model)
            .is_some_and(|r| r.state == ModelState::Redirected)
    });
    (events, signal || redirected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_registry::{parse_xai_catalog, Listing};
    use serde_json::json;

    fn other() -> serde_json::Value {
        json!({"id": "grok-4.7", "context_length": 500000,
            "prompt_text_token_price": 20000, "completion_text_token_price": 60000})
    }

    fn listing(rows: Vec<serde_json::Value>) -> Listing {
        let body = json!({ "models": rows }).to_string();
        Listing::new(
            SourceKind::XaiApi,
            parse_xai_catalog(None, Some(&body)).unwrap(),
        )
    }

    fn refresh(reg: &mut Registry, rows: Vec<serde_json::Value>, at: u64) {
        reg.apply_refresh(&[listing(rows)], &[], at);
    }

    fn call(status: CallStatus, http: u16) -> Observation {
        Observation {
            model: ID.into(),
            ts_ms: 10,
            status,
            latency_ms: 0,
            served_model: None,
            endpoint_ok: true,
            reasoning_tokens: 0,
            cost_ticks: 0,
            http,
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_registry_knows_the_published_grok5_row() {
        let p = builtin::get(ID).expect("grok-5-beta profile");
        assert_eq!(p.name.as_deref(), Some("Grok 5 (beta)"));
        assert_eq!(p.provider.as_deref(), Some("xai"));
        assert_eq!((p.context, p.max_output), (Some(576_000), Some(128_000)));
        assert_eq!(p.efforts, Some(strings(&["low", "medium", "high", "max"])));
        assert_eq!(p.default_effort.as_deref(), Some("medium"));
        assert_eq!(p.thinking_off, Some(false));
        assert_eq!(p.input, Some(strings(&["text", "image"])));
        assert_eq!(
            (p.tools, p.structured, p.reasoning),
            (Some(true), Some(true), Some(true))
        );
        assert_eq!(p.tier.as_deref(), Some("frontier"));
        assert_eq!(p.roles, Some(strings(&["long", "agentic"])));
        assert_eq!(p.intelligence, None);
        assert!(p.is_estimate("lane"));
        let prices = p.prices();
        assert_eq!(prices.long_context_threshold, Some(256_000));
        assert_eq!(prices.rates_at(255_999), Some((20_000, 2_000, 60_000)));
        assert_eq!(prices.rates_at(256_000), Some((40_000, 4_000, 120_000)));
        let beta = beta_prices().unwrap();
        assert_eq!(beta.rates_at(1_000), Some((10_000, 1_000, 30_000)));
        assert_eq!(beta.rates_at(256_000), Some((20_000, 2_000, 60_000)));
    }

    #[test]
    fn a_user_override_still_wins_over_the_grok5_row() {
        let over =
            builtin::parse("schema = 1\n[[model]]\nkey = \"grok-5-beta\"\ncontext = 300000\n")
                .unwrap();
        let rows = builtin::apply_overrides(builtin::bundled(), &over);
        let hits: Vec<_> = rows.iter().filter(|p| p.key == ID).collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].context, Some(300_000));
        assert!(hits[0].pins("context"));
        assert_eq!(hits[0].max_output, Some(128_000));
    }

    #[test]
    fn a_sparse_listing_takes_the_built_in_capabilities() {
        let mut reg = Registry::default();
        refresh(
            &mut reg,
            vec![json!({"id": ID, "context_length": 576000})],
            1,
        );
        let rec = reg.get(ID).unwrap();
        assert_eq!(rec.state, ModelState::Live);
        let m = &rec.meta;
        assert_eq!(m.efforts, Some(strings(&["low", "medium", "high", "max"])));
        assert_eq!(m.default_effort.as_deref(), Some("medium"));
        assert_eq!(m.input_modalities, Some(strings(&["text", "image"])));
        assert_eq!(
            (m.tool_calling, m.structured_output, m.max_output),
            (Some(true), Some(true), Some(128_000))
        );
        let mut plan = Registry::default();
        plan.apply_refresh(
            &[crate::model_registry::gb_listing(&[ID.into()], None)],
            &[],
            1,
        );
        let m = &plan.get(ID).unwrap().meta;
        assert_eq!(m.context_length, Some(576_000));
        assert_eq!(m.prices.rates_at(256_000), Some((40_000, 4_000, 120_000)));
    }

    #[test]
    fn the_live_listing_overrides_the_built_in_row() {
        let mut reg = Registry::default();
        refresh(
            &mut reg,
            vec![json!({
                "id": ID, "context_length": 600000,
                "prompt_text_token_price": 10000, "cached_prompt_text_token_price": 1000,
                "completion_text_token_price": 30000,
                "prompt_text_token_price_long_context": 30000,
                "completion_text_token_price_long_context": 90000,
                "long_context_threshold": 300000,
                "input_modalities": ["text"],
                "capabilities": {"reasoning_effort": ["low", "high"],
                    "default_reasoning_effort": "high",
                    "function_calling": false, "structured_outputs": false}
            })],
            1,
        );
        let m = &reg.get(ID).unwrap().meta;
        assert_eq!(m.context_length, Some(600_000));
        assert_eq!(m.prices.rates_at(299_999), Some((10_000, 1_000, 30_000)));
        assert_eq!(m.prices.rates_at(300_000), Some((30_000, 3_000, 90_000)));
        assert_eq!(m.efforts, Some(strings(&["low", "high"])));
        assert_eq!(m.default_effort.as_deref(), Some("high"));
        assert_eq!(m.input_modalities, Some(strings(&["text"])));
        assert_eq!(
            (m.tool_calling, m.structured_output),
            (Some(false), Some(false))
        );
        assert_eq!((m.card.caps.vision, m.card.caps.tools), (Some(0), Some(0)));
        let profile = crate::model_registry::profile::ModelProfile::build(
            m,
            crate::model_registry::profile::ProbeResult::status("ok"),
            1,
        );
        assert_eq!(profile.runtime.effort_map["xhigh"].as_deref(), Some("high"));
        remember(&reg);
        assert_eq!(wire_effort("max"), Some("high"));
        refresh(&mut reg, vec![other()], 2);
        remember(&reg);
        assert_eq!(wire_effort("max"), Some("max"));
    }

    #[test]
    fn aliases_come_only_from_the_listing() {
        assert!(builtin::get(ID).unwrap().aliases.is_empty());
        assert!(!is_grok5("grok-5"));
        assert!(!is_grok5("fixture-alias-5"));
        assert!(!is_grok5("openrouter/x-ai/grok-5-beta"));

        let dir = std::env::temp_dir().join(format!("grok5-alias-{}", std::process::id()));
        let mut reg = Registry::default();
        refresh(
            &mut reg,
            vec![json!({"id": ID, "aliases": ["fixture-alias-5"], "context_length": 576000})],
            1,
        );
        assert_eq!(reg.get("fixture-alias-5").unwrap().meta.id, ID);
        crate::model_registry::store::save_registry(&dir, &reg).unwrap();
        remember(&{
            let mut bare = Registry::default();
            refresh(&mut bare, vec![other()], 1);
            bare
        });
        assert!(!is_grok5("fixture-alias-5"));
        crate::model_registry::store::load_registry(&dir);
        assert!(is_grok5("fixture-alias-5"));
        assert!(crate::accepts_reasoning_effort("fixture-alias-5"));
        assert_eq!(builtin::get("fixture-alias-5").unwrap().key, ID);
        refresh(&mut reg, vec![other()], 2);
        reg.models.remove(ID);
        remember(&reg);
        assert!(!is_grok5("fixture-alias-5"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn efforts_stay_on_the_grok5_menu() {
        let menu = strings(&EFFORTS);
        for (rung, want) in [
            ("none", "low"),
            ("minimal", "low"),
            ("low", "low"),
            ("medium", "medium"),
            ("high", "high"),
            ("xhigh", "max"),
            ("max", "max"),
        ] {
            assert_eq!(clamp(rung, &menu).as_deref(), Some(want), "{rung}");
        }
        assert_eq!(clamp("max", &[]), None);
        assert_eq!(wire_effort("none"), None);
        assert_eq!(wire_effort("turbo"), None);
        assert_eq!(wire_effort("xhigh"), Some("max"));
        let mut meta = ModelMeta::bare(ID);
        meta.efforts = Some(menu);
        let profile = crate::model_registry::profile::ModelProfile::build(
            &meta,
            crate::model_registry::profile::ProbeResult::status("ok"),
            1,
        );
        assert_eq!(profile.runtime.effort_map["xhigh"].as_deref(), Some("max"));
    }

    #[test]
    fn access_follows_the_listing_and_comes_back_on_refresh() {
        let mut reg = Registry::default();
        assert_eq!(
            access(&reg, false).reason(),
            "Sign in with Grok to check Grok 5 access."
        );
        assert_eq!(access(&reg, true), Access::Checking);
        refresh(&mut reg, vec![other()], 1);
        assert_eq!(state(&reg), Some(ModelState::NotInPlan));
        assert_eq!(
            access(&reg, true).reason(),
            "Grok 5 beta isn't available on this account."
        );
        let both = || vec![other(), json!({"id": ID, "context_length": 576000})];
        refresh(&mut reg, both(), 2);
        assert_eq!(access(&reg, true), Access::Available);
        refresh(&mut reg, vec![other()], 3);
        assert_eq!(reg.get(ID).unwrap().state, ModelState::NotInPlan);
        assert_eq!(access(&reg, true), Access::Unavailable);
        refresh(&mut reg, both(), 4);
        assert_eq!(access(&reg, true), Access::Available);
    }

    #[test]
    fn a_refused_call_takes_grok5_out_until_the_next_refresh() {
        assert!(access_denied(
            404,
            "The model grok-5-beta does not exist or your team t1 does not have access to it."
        ));
        assert!(access_denied(
            403,
            "This model is not available to your team."
        ));
        assert!(!access_denied(
            403,
            "Your team has used all available credits for this model."
        ));
        assert!(!access_denied(
            400,
            "Argument not supported on this model: presencePenalty"
        ));
        assert!(!access_denied(500, "model not found"));

        let mut reg = Registry::default();
        let rows = || vec![other(), json!({"id": ID, "context_length": 576000})];
        refresh(&mut reg, rows(), 1);
        let (_, early) = fold(
            &mut reg,
            &[
                call(CallStatus::NotFound, 404),
                call(CallStatus::NotFound, 404),
            ],
        );
        assert!(!early, "no early refresh that would retry it at once");
        let rec = reg.get(ID).unwrap();
        assert_eq!(rec.state, ModelState::NotInPlan);
        assert_eq!(rec.reason, NO_ACCESS);
        refresh(&mut reg, rows(), 20);
        assert_eq!(reg.get(ID).unwrap().state, ModelState::Live);
    }
}
