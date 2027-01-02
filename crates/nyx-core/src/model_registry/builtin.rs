//! The built-in model profiles: what the router knows about every cloud
//! model Nyx Agent reaches before it has measured anything — capability
//! priors, roles, intelligence tier, prices, window, modalities and tool
//! support. The rows live in `data/model_profiles.toml`, ship with the
//! app, and are kept current by `.github/scripts/model_profiles.py`
//! (see `docs/model-profiles.md`). Local models keep their own profiles in
//! `data/local_catalog.toml`.
//!
//! A listing's own figures win over a row, except the fields a row pins.
//! A user's `{config}/models/profile_overrides.toml` (same schema) wins
//! over both: its fields replace the bundled row's and count as pinned.
//!
//! Prices are USD cents per 100M tokens ($1 per 1M is 10_000).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use serde::Deserialize;

use crate::local_facts::routing;

use super::record::{model_id_stem, CapabilityScores, DataPolicy, ModelCard, Prices};

const BUNDLED: &str = include_str!("../../data/model_profiles.toml");
/// The Grok 5 beta row, kept apart from the file the weekly updater rewrites.
const BUNDLED_GROK5: &str = include_str!("../../data/model_profiles_grok5.toml");
pub const SCHEMA: u32 = 1;
/// The user's override file, under `{config}/models/`.
pub const OVERRIDE_FILE: &str = "profile_overrides.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caps {
    pub chat: Option<u8>,
    pub code: Option<u8>,
    pub tools: Option<u8>,
    pub reasoning: Option<u8>,
    pub long_context: Option<u8>,
    pub vision: Option<u8>,
    pub audio: Option<u8>,
    /// Web search and research.
    pub search: Option<u8>,
}

/// The Grok lane picker's seed scores (`route::capabilities`): set on the
/// derived lane caps for this family; `speed_floor` only raises speed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lane {
    pub reasoning: Option<u8>,
    pub code: Option<u8>,
    pub long_context: Option<u8>,
    pub tools: Option<u8>,
    pub speed_floor: Option<u8>,
}

/// One model's profile. Every field but `key` may be left out; a missing
/// field is unknown, never zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The wire id: `grok-4.7`, `claude-sonnet-5.5`, `deepseek/deepseek-v4.1-flash-1214`.
    pub key: String,
    pub name: Option<String>,
    /// `xai`, `anthropic` or `openrouter`.
    pub provider: Option<String>,
    /// The same model's OpenRouter id, for the updater's cross-check.
    pub mirror: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// `frontier`, `flagship`, `workhorse`, `fast`, `paid` or `free`.
    pub tier: Option<String>,
    /// Artificial Analysis Intelligence Index (0-100), where published.
    pub intelligence: Option<u8>,
    pub roles: Option<Vec<String>>,
    pub caps: Option<Caps>,
    pub lane: Option<Lane>,
    /// Task tags this model fits (`chat`, `code`, `reasoning`, `tools`, …).
    pub best_for: Option<Vec<String>>,
    /// Task tags this model should not take when a better fit exists.
    pub avoid_for: Option<Vec<String>>,
    /// Relative speed band: `instant`, `fast`, `standard`, or `slow`.
    pub speed_tier: Option<String>,
    /// How far the price goes for the capability it delivers (0–100).
    pub cost_efficiency: Option<u8>,
    /// Prior that tool calls land correctly (0–100); live health still wins.
    pub tool_reliability: Option<u8>,
    /// Concise routing rationale the scorer and hybrid can quote.
    pub why: Option<String>,
    /// Dedicated uncensored/abliterated route target (local catalog subset).
    /// Cloud rows leave this unset; only marked locals are proactive 18+ picks.
    pub uncensored: Option<bool>,
    pub prompt: Option<u64>,
    pub cached: Option<u64>,
    pub cache_write: Option<u64>,
    pub completion: Option<u64>,
    pub prompt_long: Option<u64>,
    pub completion_long: Option<u64>,
    pub long_threshold: Option<u64>,
    pub context: Option<u64>,
    pub max_output: Option<u64>,
    pub input: Option<Vec<String>>,
    pub output: Option<Vec<String>>,
    pub tools: Option<bool>,
    pub structured: Option<bool>,
    pub reasoning: Option<bool>,
    /// Reference only: efforts are applied from a provider's own listing.
    pub efforts: Option<Vec<String>>,
    pub default_effort: Option<String>,
    /// Whether a request may turn thinking off. `false`: adaptive thinking
    /// is always on, and a request that disables it is an API error.
    pub thinking_off: Option<bool>,
    /// Training data cutoff, `YYYY-MM`.
    pub cutoff: Option<String>,
    pub trains: Option<bool>,
    pub retains: Option<bool>,
    pub moderated: Option<bool>,
    pub expires: Option<String>,
    pub hosts: Option<u32>,
    pub probation: Option<bool>,
    pub speed_tps: Option<u64>,
    pub source: Option<String>,
    /// The day a person or the updater last checked the facts.
    pub verified: Option<String>,
    /// Fields that are judgment, not a provider's stated fact.
    #[serde(default)]
    pub estimate: Vec<String>,
    /// Fields that beat a listing's own figure.
    #[serde(default)]
    pub pin: Vec<String>,
    /// The day the provider stopped listing it.
    pub gone_since: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doc {
    schema: u32,
    #[serde(default, rename = "updated")]
    _updated: Option<String>,
    #[serde(default)]
    retired: Vec<String>,
    /// OpenRouter's free models in the order "Free — automatic" tries them.
    #[serde(default)]
    free_chain: Vec<String>,
    #[serde(default)]
    model: Vec<Profile>,
}

/// Parse a profiles document (the bundled file or a user's overrides).
pub fn parse(text: &str) -> Result<Vec<Profile>, String> {
    parse_doc(text).map(|doc| doc.model)
}

fn parse_doc(text: &str) -> Result<Doc, String> {
    let doc: Doc = toml::from_str(text).map_err(|e| e.to_string())?;
    if doc.schema != SCHEMA {
        return Err(format!("schema {} (this build reads {SCHEMA})", doc.schema));
    }
    Ok(doc)
}

fn bundled_doc() -> &'static Doc {
    static DOC: OnceLock<Doc> = OnceLock::new();
    DOC.get_or_init(|| {
        let mut doc = parse_doc(BUNDLED).unwrap_or_default();
        for row in parse(BUNDLED_GROK5).unwrap_or_default() {
            // A row the main file carries itself stands.
            if !doc.model.iter().any(|p| p.key == row.key) {
                doc.model.push(row);
            }
        }
        doc
    })
}

fn bundled_rows() -> &'static [Profile] {
    &bundled_doc().model
}

/// Explicit catalog retirements and floating aliases cannot become Auto
/// candidates again via provider discovery. Other providers are unaffected.
pub(super) fn catalog_excluded(id: &str) -> bool {
    id.strip_prefix("openrouter/")
        .is_some_and(|key| key.starts_with('~') || bundled_doc().retired.iter().any(|k| k == key))
}

/// Merge override rows onto base rows: an override's set fields replace
/// the base row's and join its pins; an unknown key adds a row.
pub fn apply_overrides(base: &[Profile], overrides: &[Profile]) -> Vec<Profile> {
    let mut out = base.to_vec();
    for o in overrides {
        match out.iter_mut().find(|p| p.key == o.key) {
            Some(p) => p.overlay(o),
            None => {
                let mut row = o.clone();
                row.pin = row.set_fields();
                out.push(row);
            }
        }
    }
    out
}

struct Installed {
    rows: Arc<[Profile]>,
    /// The user's own order. Empty: the bundled one stands.
    free_chain: Vec<String>,
    error: Option<String>,
}

fn installed() -> &'static RwLock<Option<Installed>> {
    static CELL: OnceLock<RwLock<Option<Installed>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(None))
}

pub fn override_path(config_dir: &Path) -> PathBuf {
    super::store::models_dir(config_dir).join(OVERRIDE_FILE)
}

/// Read the user's override file (if any) and make it part of every
/// lookup from now on. A file that doesn't parse is ignored as a whole
/// and its error kept for [`override_error`]; the bundled rows stand.
pub fn install_overrides(config_dir: &Path) {
    let path = override_path(config_dir);
    let (rows, free_chain, error) = match std::fs::read_to_string(&path) {
        Ok(text) => match parse_doc(&text) {
            Ok(over) => (
                apply_overrides(bundled_rows(), &over.model),
                over.free_chain,
                None,
            ),
            Err(e) => (
                bundled_rows().to_vec(),
                Vec::new(),
                Some(format!("{}: {e}", path.display())),
            ),
        },
        Err(_) => (bundled_rows().to_vec(), Vec::new(), None),
    };
    if let Ok(mut cell) = installed().write() {
        *cell = Some(Installed {
            rows: rows.into(),
            free_chain,
            error,
        });
    }
}

/// Why the user's override file was ignored, if it was.
pub fn override_error() -> Option<String> {
    installed().read().ok()?.as_ref()?.error.clone()
}

/// A snapshot of the profiles in effect, shared so lookups don't copy the catalog.
enum Current {
    Bundled(&'static [Profile]),
    Installed(Arc<[Profile]>),
}

impl std::ops::Deref for Current {
    type Target = [Profile];

    fn deref(&self) -> &[Profile] {
        match self {
            Self::Bundled(rows) => rows,
            Self::Installed(rows) => rows,
        }
    }
}

fn current() -> Current {
    if let Ok(cell) = installed().read() {
        if let Some(i) = cell.as_ref() {
            return Current::Installed(Arc::clone(&i.rows));
        }
    }
    Current::Bundled(bundled_rows())
}

/// Every profile in effect: bundled rows with the user's overrides.
pub fn all() -> Vec<Profile> {
    current().to_vec()
}

/// The bundled rows alone, before any override.
pub fn bundled() -> &'static [Profile] {
    bundled_rows()
}

/// Lowercase, `-latest` and a trailing 8-digit date stamp dropped.
fn trim_suffixes(id: &str) -> String {
    let mut s = id.trim().to_ascii_lowercase();
    loop {
        if let Some(rest) = s.strip_suffix("-latest") {
            s = rest.to_string();
            continue;
        }
        if let Some((head, tail)) = s.rsplit_once('-') {
            if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) {
                s = head.to_string();
                continue;
            }
        }
        return s;
    }
}

/// `claude-sonnet-5-5` -> `claude-sonnet-5.5`: Anthropic's API writes the
/// version with a hyphen, OpenRouter and the profiles with a dot.
fn dotted_version(id: &str) -> Option<String> {
    let (head, minor) = id.rsplit_once('-')?;
    let (stem, major) = head.rsplit_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{stem}-{major}.{minor}"))
}

/// ChatGPT plan ids reuse the OpenAI profile rows (`chatgpt/gpt-6.1-sol` →
/// `openai/gpt-6.1-sol`). Other ids stay as written.
pub(crate) fn profile_lookup_id(id: &str) -> String {
    let id = id.trim();
    if let Some(slug) = id
        .get(.."chatgpt/".len())
        .filter(|p| p.eq_ignore_ascii_case("chatgpt/"))
        .and_then(|_| id.get("chatgpt/".len()..))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        format!("openai/{slug}")
    } else {
        id.to_string()
    }
}

/// Bundled OpenAI family rows for `gpt-6.*-astra/sol/terra/luna`. Picks the
/// newest key already in the profile table; never invents a slug.
pub(crate) fn openai_family_key(id: &str) -> Option<String> {
    let mapped = profile_lookup_id(id);
    let slug = mapped
        .rsplit('/')
        .next()
        .unwrap_or(mapped.as_str())
        .to_ascii_lowercase();
    let rest = slug.strip_prefix("gpt-6")?;
    let rest = rest
        .strip_prefix('.')
        .map_or(rest, |r| r.trim_start_matches(|c: char| c.is_ascii_digit()));
    let family = rest.strip_prefix('-').unwrap_or(rest);
    let family = family.split('-').next().unwrap_or(family);
    if !matches!(family, "luna" | "terra" | "sol" | "astra") {
        return None;
    }
    let suffix = format!("-{family}");
    current()
        .iter()
        .filter(|p| {
            p.key
                .strip_prefix("openai/")
                .is_some_and(|s| s.starts_with("gpt-6") && s.ends_with(&suffix))
        })
        .max_by_key(|p| gpt6_rank(&p.key))
        .map(|p| p.key.clone())
}

/// Rank `openai/gpt-6-luna` as 6.0 and `openai/gpt-6.3-astra` as 6.3.
fn gpt6_rank(key: &str) -> (u32, u32) {
    let slug = key.rsplit('/').next().unwrap_or(key);
    let Some(rest) = slug.strip_prefix("gpt-6") else {
        return (0, 0);
    };
    if rest.starts_with('-') {
        return (6, 0);
    }
    let Some(ver) = rest.strip_prefix('.') else {
        return (6, 0);
    };
    let minor = ver
        .split('-')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    (6, minor)
}

/// The names a registry id may go by, most specific first.
fn candidates(id: &str) -> Vec<String> {
    let mapped = profile_lookup_id(id);
    let mapped_l = mapped.to_ascii_lowercase();
    let mut out = Vec::new();
    // Keep the vendor/model form so `openai/*` and `google/*` keys can match.
    if mapped_l.contains('/') {
        out.push(mapped_l.clone());
        let trimmed = trim_suffixes(&mapped_l);
        if trimmed != mapped_l {
            out.push(trimmed);
        }
    }
    let wire = super::discover::split_provider_model(&mapped).map_or(mapped.as_str(), |(_, m)| m);
    let wire = wire.to_ascii_lowercase();
    if !out.contains(&wire) {
        out.push(wire.clone());
    }
    let last = wire.rsplit('/').next().unwrap_or(&wire).to_string();
    for base in [wire.clone(), last] {
        let trimmed = trim_suffixes(&base);
        for c in [
            Some(base.clone()),
            Some(trimmed.clone()),
            dotted_version(&trimmed),
            Some(model_id_stem(&base)),
        ]
        .into_iter()
        .flatten()
        {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

fn find_in<'a>(rows: &'a [Profile], id: &str) -> Option<&'a Profile> {
    let names = |p: &'a Profile| std::iter::once(&p.key).chain(p.aliases.iter());
    for c in candidates(id) {
        // Slash-containing candidates (wire or suffix-trimmed wire) may match
        // vendor/model keys; slashless fallback stems only match slashless keys.
        let hit = rows.iter().find(|p| {
            names(p).any(|n| n.eq_ignore_ascii_case(&c) && (c.contains('/') || !n.contains('/')))
        });
        if hit.is_some() {
            return hit;
        }
    }
    if super::grok5::is_grok5(id) {
        return rows.iter().find(|p| p.key == super::grok5::ID);
    }
    if let Some(fam) = openai_family_key(id) {
        return rows.iter().find(|p| p.key.eq_ignore_ascii_case(&fam));
    }
    None
}

/// The profile for a registry id (`grok-4.7-0414`, `anthropic/claude-sonnet-5-5`,
/// `openrouter/anthropic/claude-sonnet-5.5`, `openrouter/x-ai/grok-4.7`, …).
pub fn get(id: &str) -> Option<Profile> {
    if catalog_excluded(id) {
        return None;
    }
    find_in(&current(), id).cloned()
}

/// The row whose key is exactly `key`, `:free` included: a free variant never
/// reads the paid model's row.
pub fn exact(key: &str) -> Option<Profile> {
    current().iter().find(|p| p.key == key).cloned()
}

/// The order "Free — automatic" tries free models in: the user's own, else
/// the bundled one.
pub fn free_chain() -> Vec<String> {
    installed()
        .read()
        .ok()
        .and_then(|cell| cell.as_ref().map(|i| i.free_chain.clone()))
        .filter(|own| !own.is_empty())
        .unwrap_or_else(|| bundled_doc().free_chain.clone())
}

/// The Grok lane seed for an id: its own row's, or a family row's when
/// the id's stem extends a key (`grok-4.7-fast` takes `grok-4.7`'s).
pub fn lane_for(id: &str) -> Option<Lane> {
    let rows = current();
    if let Some(p) = find_in(&rows, id) {
        return p.lane.clone();
    }
    let stem = model_id_stem(id).to_ascii_lowercase();
    rows.iter()
        .filter(|p| p.lane.is_some() && stem.starts_with(&format!("{}-", p.key)))
        .max_by_key(|p| p.key.len())
        .and_then(|p| p.lane.clone())
}

/// Fallback lane scores for an id whose profile has no `lane`.
pub fn fallback_seed(id: &str) -> Option<routing::CloudSeed> {
    if lane_for(id).is_some() {
        return None;
    }
    routing::current().cloud(id)?.seed
}

/// Whether `id` runs several agents at once: its profile's roles decide
/// when it has any, else the routing facts' flag.
pub fn is_multi_agent(id: &str) -> bool {
    let facts = routing::current();
    let rows = current();
    let stamp = (rows.as_ptr() as usize, std::ptr::from_ref(facts) as usize);
    let mut cache = MULTI_AGENT.lock().unwrap_or_else(|e| e.into_inner());
    let cache = match cache.as_mut() {
        Some(c) if c.stamp == stamp => c,
        _ => cache.insert(MultiAgentCache {
            stamp,
            rows,
            seen: HashMap::new(),
        }),
    };
    if let Some(&hit) = cache.seen.get(id) {
        return hit;
    }
    let roles = (!catalog_excluded(id))
        .then(|| find_in(&cache.rows, id))
        .flatten()
        .and_then(|p| p.roles.as_deref());
    let hit = match roles {
        Some(roles) => facts.multi_agent_role(roles),
        None => facts.cloud(id).is_some_and(|c| c.multi_agent),
    };
    if cache.seen.len() >= 4_096 {
        cache.seen.clear();
    }
    cache.seen.insert(id.to_string(), hit);
    hit
}

/// The words that ask for multi-agent model `id` by name.
pub fn multi_agent_name(id: &str) -> String {
    if let Some(name) = routing::current()
        .cloud(id)
        .and_then(|c| c.named_by.clone())
    {
        return name;
    }
    let id = id.trim();
    model_id_stem(id.rsplit('/').next().unwrap_or(id))
}

/// [`is_multi_agent`] answers for one set of profiles and facts. Holding
/// the rows keeps their address from being reused.
struct MultiAgentCache {
    stamp: (usize, usize),
    rows: Current,
    seen: HashMap<String, bool>,
}

static MULTI_AGENT: Mutex<Option<MultiAgentCache>> = Mutex::new(None);

impl Profile {
    /// Is this field pinned (does it beat a listing)?
    pub fn pins(&self, field: &str) -> bool {
        self.pin.iter().any(|f| f == field)
    }

    pub fn is_estimate(&self, field: &str) -> bool {
        self.estimate.iter().any(|f| f == field)
    }

    pub fn prices(&self) -> Prices {
        Prices {
            prompt: self.prompt,
            cached: self.cached,
            cache_write: self.cache_write,
            completion: self.completion,
            prompt_long: self.prompt_long,
            completion_long: self.completion_long,
            long_context_threshold: self.long_threshold,
        }
    }

    pub fn card(&self) -> ModelCard {
        let c = self.caps.clone().unwrap_or_default();
        ModelCard {
            route: None,
            caps: CapabilityScores {
                chat: c.chat,
                code: c.code,
                tools: c.tools,
                reasoning: c.reasoning,
                long_context: c.long_context,
                vision: c.vision,
                audio: c.audio,
                search: c.search,
            },
            roles: self.roles.clone().unwrap_or_default(),
            best_for: self.best_for.clone().unwrap_or_default(),
            avoid_for: self.avoid_for.clone().unwrap_or_default(),
            speed_tier: self.speed_tier.clone(),
            cost_efficiency: self.cost_efficiency,
            tool_reliability: self.tool_reliability,
            why: self.why.clone(),
            uncensored: self.uncensored,
            data_policy: DataPolicy {
                trains: self.trains,
                retains: self.retains,
                moderated: self.moderated,
            },
            expires: self.expires.clone(),
            hosts: self.hosts,
            probation: self.probation.unwrap_or(false),
            speed_tps: self.speed_tps,
            ttft_ms: None,
            intelligence: self.intelligence,
            tier: self.tier.clone(),
            gone_since: self.gone_since.clone(),
        }
    }

    /// The names of the fields this row sets (beyond its key), as the
    /// file spells them. Override rows pin exactly these.
    pub fn set_fields(&self) -> Vec<String> {
        let mut out = Vec::new();
        macro_rules! check {
            ($($f:ident),*) => {$(
                if self.$f.is_some() { out.push(stringify!($f).to_string()); }
            )*};
        }
        check!(
            name,
            provider,
            mirror,
            tier,
            intelligence,
            roles,
            caps,
            lane,
            best_for,
            avoid_for,
            speed_tier,
            cost_efficiency,
            tool_reliability,
            why,
            uncensored,
            prompt,
            cached,
            cache_write,
            completion,
            prompt_long,
            completion_long,
            long_threshold,
            context,
            max_output,
            input,
            output,
            tools,
            structured,
            reasoning,
            efforts,
            default_effort,
            thinking_off,
            cutoff,
            trains,
            retains,
            moderated,
            expires,
            hosts,
            probation,
            speed_tps,
            source,
            verified,
            gone_since,
            note
        );
        if !self.aliases.is_empty() {
            out.push("aliases".into());
        }
        out
    }

    /// Lay an override row over this one: its set fields replace ours and
    /// are pinned.
    fn overlay(&mut self, o: &Profile) {
        macro_rules! take {
            ($($f:ident),*) => {$(
                if o.$f.is_some() { self.$f.clone_from(&o.$f); }
            )*};
        }
        take!(
            name,
            provider,
            mirror,
            tier,
            intelligence,
            roles,
            best_for,
            avoid_for,
            speed_tier,
            cost_efficiency,
            tool_reliability,
            why,
            uncensored,
            prompt,
            cached,
            cache_write,
            completion,
            prompt_long,
            completion_long,
            long_threshold,
            context,
            max_output,
            input,
            output,
            tools,
            structured,
            reasoning,
            efforts,
            default_effort,
            thinking_off,
            cutoff,
            trains,
            retains,
            moderated,
            expires,
            hosts,
            probation,
            speed_tps,
            source,
            verified,
            gone_since,
            note
        );
        if let Some(oc) = &o.caps {
            let dc = self.caps.get_or_insert_with(Caps::default);
            if oc.chat.is_some() {
                dc.chat = oc.chat;
            }
            if oc.code.is_some() {
                dc.code = oc.code;
            }
            if oc.tools.is_some() {
                dc.tools = oc.tools;
            }
            if oc.reasoning.is_some() {
                dc.reasoning = oc.reasoning;
            }
            if oc.long_context.is_some() {
                dc.long_context = oc.long_context;
            }
            if oc.vision.is_some() {
                dc.vision = oc.vision;
            }
            if oc.audio.is_some() {
                dc.audio = oc.audio;
            }
            if oc.search.is_some() {
                dc.search = oc.search;
            }
        }
        if let Some(ol) = &o.lane {
            let dl = self.lane.get_or_insert_with(Lane::default);
            if ol.reasoning.is_some() {
                dl.reasoning = ol.reasoning;
            }
            if ol.code.is_some() {
                dl.code = ol.code;
            }
            if ol.long_context.is_some() {
                dl.long_context = ol.long_context;
            }
            if ol.tools.is_some() {
                dl.tools = ol.tools;
            }
            if ol.speed_floor.is_some() {
                dl.speed_floor = ol.speed_floor;
            }
        }
        for a in &o.aliases {
            if !self.aliases.contains(a) {
                self.aliases.push(a.clone());
            }
        }
        for f in o.set_fields().into_iter().chain(o.pin.iter().cloned()) {
            if !self.pin.contains(&f) {
                self.pin.push(f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field name a row may list in `estimate` or `pin`.
    const FIELD_NAMES: &[&str] = &[
        "name",
        "provider",
        "mirror",
        "aliases",
        "tier",
        "intelligence",
        "roles",
        "caps",
        "lane",
        "best_for",
        "avoid_for",
        "speed_tier",
        "cost_efficiency",
        "tool_reliability",
        "why",
        "uncensored",
        "prompt",
        "cached",
        "cache_write",
        "completion",
        "prompt_long",
        "completion_long",
        "long_threshold",
        "context",
        "max_output",
        "input",
        "output",
        "tools",
        "structured",
        "reasoning",
        "efforts",
        "default_effort",
        "thinking_off",
        "cutoff",
        "trains",
        "retains",
        "moderated",
        "expires",
        "hosts",
        "probation",
        "speed_tps",
        "source",
        "verified",
        "gone_since",
        "note",
    ];

    #[test]
    fn openrouter_openai_catalog_priors_enrich_discovered_models() {
        use crate::model_registry::{card, search_scores, ModelMeta};

        for key in [
            "openai/gpt-6.3-astra",
            "openai/gpt-6.2-astra",
            "openai/gpt-6.2-sol",
            "openai/gpt-5.4",
            "openai/gpt-5.4-mini",
            "openai/gpt-5.4-pro",
            "openai/gpt-chat-latest",
        ] {
            let mut meta = ModelMeta {
                id: format!("openrouter/{key}"),
                ..ModelMeta::default()
            };
            card::fill(&mut meta, &[]);
            assert!(meta.context_length.is_some(), "{key}");
            assert_eq!(meta.tool_calling, Some(true), "{key}");
            assert!(
                meta.input_modalities
                    .as_ref()
                    .is_some_and(|modes| modes.iter().any(|m| m == "image")),
                "{key}"
            );
            assert!(
                search_scores::get(key).is_some_and(|row| row.estimate),
                "{key}"
            );
            assert_eq!(meta.card.caps.search, search_scores::for_id(key), "{key}");
        }
    }

    #[test]
    fn retired_keys_and_moving_aliases_have_no_bundled_profile() {
        for key in &bundled_doc().retired {
            assert!(catalog_excluded(&format!("openrouter/{key}")));
            assert!(bundled().iter().all(|row| row.key != *key));
        }
        for id in [
            "openrouter/~recursive/flint-latest:free",
            "openrouter/~z-ai/glm-latest:free",
        ] {
            assert!(catalog_excluded(id));
            assert!(get(id).is_none());
        }
        for id in [
            "openrouter/recursive/flint-v1.1:free",
            "openrouter/z-ai/glm-5.3:free",
            "openrouter/deepseek/deepseek-v4.1-flash-1214",
        ] {
            assert!(!catalog_excluded(id));
            assert!(get(id).is_some());
        }
    }

    #[test]
    fn the_bundled_file_parses_and_every_row_is_sound() {
        let rows = bundled();
        assert!(rows.len() >= 40, "{} rows", rows.len());
        let mut keys = std::collections::BTreeSet::new();
        for p in rows {
            assert!(keys.insert(p.key.clone()), "duplicate key {}", p.key);
            for a in &p.aliases {
                assert!(keys.insert(a.clone()), "{}: alias {a} reused", p.key);
            }
            let provider = p.provider.as_deref().unwrap_or("");
            assert!(
                ["xai", "anthropic", "openrouter"].contains(&provider),
                "{}: provider {provider:?}",
                p.key
            );
            assert!(
                p.source.is_some() && p.verified.is_some(),
                "{}: source and date",
                p.key
            );
            for f in p.estimate.iter().chain(&p.pin) {
                assert!(
                    FIELD_NAMES.contains(&f.as_str()),
                    "{}: unknown field {f}",
                    p.key
                );
            }
            if p.caps.is_some() {
                assert!(
                    p.is_estimate("caps"),
                    "{}: caps are judgment, mark them",
                    p.key
                );
            }
            if let (Some(a), Some(b)) = (p.prompt, p.prompt_long) {
                assert!(b >= a, "{}: long rate below short", p.key);
            }
            for v in [p.intelligence].into_iter().flatten() {
                assert!(v <= 100, "{}", p.key);
            }
            if p.gone_since.is_none() {
                assert!(
                    p.context.is_some_and(|n| n > 0),
                    "{}: context required",
                    p.key
                );
                assert!(
                    p.input.as_ref().is_some_and(|modes| !modes.is_empty()),
                    "{}: explicit input modalities required",
                    p.key
                );
            }
            // Selection metadata is required: no sparse routing priors.
            assert!(
                p.caps.is_some() && p.roles.as_ref().is_some_and(|r| !r.is_empty()),
                "{}: caps and roles required",
                p.key
            );
            // No Artificial Analysis index is published for the Grok 5 beta.
            if p.key == super::super::grok5::ID {
                assert_eq!(p.intelligence, None, "{}", p.key);
            } else {
                assert!(p.intelligence.is_some(), "{}: intelligence required", p.key);
            }
            assert!(
                p.best_for.as_ref().is_some_and(|v| !v.is_empty()),
                "{}: best_for required",
                p.key
            );
            assert!(
                p.avoid_for.as_ref().is_some_and(|v| !v.is_empty()),
                "{}: avoid_for required",
                p.key
            );
            assert!(
                matches!(
                    p.speed_tier.as_deref(),
                    Some("instant" | "fast" | "standard" | "slow")
                ),
                "{}: speed_tier {:?}",
                p.key,
                p.speed_tier
            );
            assert!(
                p.cost_efficiency.is_some_and(|c| c <= 100),
                "{}: cost_efficiency",
                p.key
            );
            assert!(
                p.tool_reliability.is_some_and(|c| c <= 100),
                "{}: tool_reliability",
                p.key
            );
            assert!(
                p.why.as_ref().is_some_and(|w| !w.trim().is_empty()),
                "{}: why required",
                p.key
            );
            if provider == "openrouter" && p.key.ends_with(":free") {
                assert_eq!((p.prompt, p.completion), (Some(0), Some(0)), "{}", p.key);
            }
        }
    }

    #[test]
    fn claude_5_6_rows_carry_the_card_figures_and_the_api_guards() {
        // (key, $/1M in, $/1M out, tier) from the Command Center card.
        for (id, key, prompt, completion, tier) in [
            (
                "anthropic/claude-opus-5-6",
                "claude-opus-5.6",
                40_000,
                200_000,
                "frontier",
            ),
            (
                "claude-sonnet-5-6",
                "claude-sonnet-5.6",
                20_000,
                100_000,
                "flagship",
            ),
        ] {
            let p = get(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(p.key, key);
            assert_eq!(
                (p.prompt, p.completion),
                (Some(prompt), Some(completion)),
                "{id}"
            );
            assert_eq!(
                (p.context, p.max_output, p.cutoff.as_deref()),
                (Some(1_000_000), Some(128_000), Some("2026-10")),
                "{id}"
            );
            assert_eq!(p.tier.as_deref(), Some(tier), "{id}");
            // (a) thinking can't be turned off; (c) no strict schema
            // match, pinned over a listing that claims one.
            assert_eq!(
                (p.thinking_off, p.structured),
                (Some(false), Some(false)),
                "{id}"
            );
            assert!(p.pins("structured"), "{id}");
        }
        assert_eq!(get("claude-opus-5-5").unwrap().thinking_off, None);
        assert_eq!(get("claude-fable-5-2").unwrap().thinking_off, Some(false));
    }

    #[test]
    fn selection_metadata_reaches_the_model_card() {
        let card = get("claude-haiku-5.5").expect("haiku").card();
        assert!(card.best_for.iter().any(|t| t == "chat_quick"));
        assert_eq!(card.speed_tier.as_deref(), Some("instant"));
        assert!(card.cost_efficiency.is_some_and(|c| c >= 85));
        assert!(card.why.as_deref().is_some_and(|w| w.contains("Cheapest")));
    }

    #[test]
    fn ids_match_across_the_forms_each_provider_writes() {
        let key = |id: &str| get(id).map(|p| p.key).unwrap_or_default();
        // Anthropic's API (hyphen), OpenRouter (dot), with prefixes and dates.
        for id in [
            "anthropic/claude-sonnet-5-5",
            "anthropic/claude-sonnet-5.5",
            "openrouter/anthropic/claude-sonnet-5.5",
            "claude-sonnet-5-5-20261001",
        ] {
            assert_eq!(key(id), "claude-sonnet-5.5", "{id}");
        }
        assert_eq!(key("anthropic/claude-fable-5-2"), "claude-fable-5.2");
        // xAI: dated, -latest and aliases.
        assert_eq!(key("grok-4.7-0414"), "grok-4.7");
        assert_eq!(key("grok-4.3-latest"), "grok-4.3");
        assert_eq!(key("grok-code-fast-1"), "grok-code-fast-1");
        assert_eq!(key("grok-code-fast"), "grok-code-fast-1");
        assert_eq!(get("grok-build-0.1"), None);
        // OpenRouter's Grok is its own row, not the direct one.
        assert_eq!(key("openrouter/x-ai/grok-4.7"), "x-ai/grok-4.7");
        assert_eq!(
            key("openrouter/nvidia/nemotron-3.5-super-vl:free"),
            "nvidia/nemotron-3.5-super-vl:free"
        );
        // Unknown and look-alike ids match nothing.
        assert_eq!(get("grok-4.7-fast"), None);
        assert_eq!(get("openrouter/openrouter/auto"), None);
        assert_eq!(get("anthropic/claude-sonnet-4"), None);
        assert_eq!(get("openrouter/other/claude-sonnet-5.5-distill"), None);
    }

    #[test]
    fn chatgpt_openai_and_google_ids_hit_vendor_profile_keys() {
        let key = |id: &str| get(id).map(|p| p.key).unwrap_or_default();
        assert_eq!(key("openai/gpt-6.1-sol"), "openai/gpt-6.1-sol");
        assert_eq!(key("chatgpt/gpt-6.1-sol"), "openai/gpt-6.1-sol");
        assert_eq!(key("google/gemini-4-argon"), "google/gemini-4-argon");
        assert_eq!(key("openai/gpt-6-luna"), "openai/gpt-6-luna");
        assert_eq!(key("openai/gpt-6.1-terra"), "openai/gpt-6.1-terra");
        assert_eq!(key("openai/gpt-6-astra"), "openai/gpt-6-astra");
        assert_eq!(key("chatgpt/gpt-6-astra"), "openai/gpt-6-astra");
        assert_eq!(key("openai/gpt-6.3-astra"), "openai/gpt-6.3-astra");
        assert_eq!(key("chatgpt/gpt-6.3-astra"), "openai/gpt-6.3-astra");
        assert_eq!(key("openai/gpt-6.2-sol"), "openai/gpt-6.2-sol");
        // Family fallback uses the newest shipped row in that family.
        assert_eq!(
            openai_family_key("chatgpt/gpt-6-astra").as_deref(),
            Some("openai/gpt-6.3-astra")
        );
        assert_eq!(get("chatgpt/not-a-real-model"), None);
    }

    #[test]
    fn lanes_follow_the_family_and_skip_unknown_lines() {
        let l = lane_for("grok-4.7-fast").unwrap();
        assert_eq!((l.reasoning, l.code), (Some(96), Some(80)));
        assert_eq!(lane_for("grok-4.3-0201").unwrap().code, Some(99));
        assert_eq!(lane_for("grok-4.5").unwrap().speed_floor, Some(55));
        assert_eq!(lane_for("grok-4.20-0309-reasoning"), None);
        assert_eq!(lane_for("grok-4.8"), None);
    }

    #[test]
    fn an_override_replaces_fields_pins_them_and_can_add_a_row() {
        let over = parse(
            r#"
            schema = 1
            [[model]]
            key = "claude-sonnet-5.5"
            prompt = 15000
            roles = ["hard_code"]

            [[model]]
            key = "acme/new-model"
            provider = "openrouter"
            context = 64000
            "#,
        )
        .unwrap();
        let rows = apply_overrides(bundled(), &over);
        let sonnet = rows.iter().find(|p| p.key == "claude-sonnet-5.5").unwrap();
        assert_eq!(sonnet.prompt, Some(15_000));
        assert_eq!(sonnet.completion, Some(100_000), "fields it left out stay");
        assert!(sonnet.pins("prompt") && sonnet.pins("roles") && !sonnet.pins("completion"));
        let new = rows.iter().find(|p| p.key == "acme/new-model").unwrap();
        assert_eq!(new.context, Some(64_000));
        assert!(new.pins("context"));
    }

    #[test]
    fn a_bad_override_file_is_refused_whole() {
        assert!(parse("schema = 1\n[[model]]\nkey = \"x\"\nprise = 1\n").is_err());
        assert!(parse("schema = 2\n").is_err());
    }

    #[test]
    fn dated_openrouter_id_matches_slash_profile_and_partial_overlay_keeps_sibling_caps() {
        let or = get("openrouter/x-ai/grok-4.7-0414").expect("openrouter vendor/model profile");
        assert_eq!(or.provider.as_deref(), Some("openrouter"));
        assert!(or.key.contains('/'));

        let base = vec![Profile {
            key: "acme/model".into(),
            caps: Some(Caps {
                chat: Some(80),
                code: Some(70),
                tools: Some(75),
                ..Caps::default()
            }),
            lane: Some(Lane {
                reasoning: Some(90),
                code: Some(85),
                ..Lane::default()
            }),
            ..Profile::default()
        }];
        let over = parse(
            r#"
            schema = 1
            [[model]]
            key = "acme/model"
            [model.caps]
            code = 99
            [model.lane]
            speed_floor = 60
            "#,
        )
        .unwrap();
        let merged = apply_overrides(&base, &over);
        let caps = merged[0].caps.as_ref().unwrap();
        assert_eq!(
            (caps.chat, caps.code, caps.tools),
            (Some(80), Some(99), Some(75))
        );
        let lane = merged[0].lane.as_ref().unwrap();
        assert_eq!(
            (lane.reasoning, lane.code, lane.speed_floor),
            (Some(90), Some(85), Some(60))
        );
    }
}
