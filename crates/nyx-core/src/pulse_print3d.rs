//! Pulse discovery of printable 3D models through official APIs.
//! MakerWorld, Printables, Thangs, Creality Cloud and MakerOnline are only
//! outbound search links; nothing here fetches those sites.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::card_taste::{self, PulseSignals};
use crate::pulse_models::visual::{PrintTechnology, VisualTags};
use crate::pulse_models::{DetailClass, ModelProfile};
use crate::pulse_sources::{canonical_url, query_value, strip_tags};
use crate::update_feed::{digest_card, public_http_url, UpdateCard};

pub const CONFIG_FILE: &str = "pulse-print3d.json";
pub const STATE_FILE: &str = "pulse-print3d-state.json";
pub const INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
const SEEN_MAX: usize = 600;
const DHASH_DISTANCE: u32 = 5;

/// `{config}/pulse-print3d.json`. GitHub needs no key; the other sources run
/// only when the user supplies credentials here or in the environment.
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// Include paid models. Free models only by default.
    pub include_paid: bool,
    pub thingiverse_token: String,
    pub myminifactory_key: String,
    pub cults3d_username: String,
    pub cults3d_api_key: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            include_paid: false,
            thingiverse_token: String::new(),
            myminifactory_key: String::new(),
            cults3d_username: String::new(),
            cults3d_api_key: String::new(),
        }
    }
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("enabled", &self.enabled)
            .field("include_paid", &self.include_paid)
            .finish_non_exhaustive()
    }
}

impl Settings {
    pub fn load(config_dir: &Path) -> Result<Self, String> {
        Self::load_with(config_dir, |name| std::env::var(name).ok())
    }

    pub fn load_with(
        config_dir: &Path,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let mut s: Self = match std::fs::read(config_dir.join(CONFIG_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| format!("{CONFIG_FILE} is not valid discovery settings"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(format!("{CONFIG_FILE}: {e}")),
        };
        for (value, name) in [
            (&mut s.thingiverse_token, "THINGIVERSE_TOKEN"),
            (&mut s.myminifactory_key, "MYMINIFACTORY_API_KEY"),
            (&mut s.cults3d_username, "CULTS3D_USERNAME"),
            (&mut s.cults3d_api_key, "CULTS3D_API_KEY"),
        ] {
            *value = value.trim().to_string();
            if value.is_empty() {
                *value = env(name).unwrap_or_default().trim().to_string();
            }
        }
        Ok(s)
    }
}

/// Lowercase words separated by single spaces.
pub fn normalize(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn trait_value(text: &str) -> String {
    let value: String = normalize(text).chars().take(40).collect();
    value.trim().to_string()
}

fn make_trait(kind: &str, value: &str) -> Option<String> {
    let value = trait_value(value);
    (!value.is_empty() && crate::redact::is_plain_text(&value))
        .then(|| format!("print3d:{kind}:{value}"))
}

fn tech_name(tech: PrintTechnology) -> &'static str {
    match tech {
        PrintTechnology::Fdm => "fdm",
        PrintTechnology::Resin => "resin",
    }
}

/// The subject, style and printing technology of an identified local model.
/// Vision tags win; 3MF metadata identifies models that were not tagged.
pub fn model_traits(profile: &ModelProfile, tags: Option<&VisualTags>) -> Vec<String> {
    let geometry_tech = profile.geometry.as_ref().and_then(|g| match g.detail {
        DetailClass::FunctionalFdm => Some(PrintTechnology::Fdm),
        DetailClass::ResinMiniature => Some(PrintTechnology::Resin),
        DetailClass::Unknown => None,
    });
    let (subject, style, tech) = if let Some(tags) = tags {
        (
            tags.subject.clone(),
            Some(tags.style.clone()),
            Some(tags.print_technology),
        )
    } else if let Some(meta) = &profile.metadata {
        let title = meta.title.as_deref().map(str::trim).unwrap_or("");
        let description = meta.description.as_deref().map(str::trim).unwrap_or("");
        let raw = if !title.is_empty() {
            title
        } else {
            description
        };
        if !crate::redact::is_plain_text(raw) {
            return Vec::new();
        }
        let subject = normalize(raw)
            .split_whitespace()
            .take(6)
            .collect::<Vec<_>>()
            .join(" ");
        let text = format!("{title} {description}");
        (subject, None, detect_tech(&text).or(geometry_tech))
    } else {
        return Vec::new();
    };
    if !crate::redact::is_plain_text(&subject) {
        return Vec::new();
    }
    let Some(subject) = make_trait("subject", &subject) else {
        return Vec::new();
    };
    let mut out = vec![subject];
    if let Some(style) = style.filter(|s| crate::redact::is_plain_text(s)) {
        out.extend(make_trait("style", &style));
    }
    if let Some(tech) = tech {
        out.extend(make_trait("tech", tech_name(tech)));
    }
    out
}

fn contains(text: &str, phrase: &str) -> bool {
    !phrase.is_empty() && format!(" {text} ").contains(&format!(" {phrase} "))
}

fn detect_tech(text: &str) -> Option<PrintTechnology> {
    let text = normalize(text);
    let resin = ["resin", "sla", "msla", "dlp"]
        .iter()
        .any(|w| contains(&text, w));
    let fdm = ["fdm", "fff", "filament"]
        .iter()
        .any(|w| contains(&text, w));
    match (fdm, resin) {
        (true, false) => Some(PrintTechnology::Fdm),
        (false, true) => Some(PrintTechnology::Resin),
        _ => None,
    }
}

/// The readable value of a `print3d:<kind>:<value>` trait.
pub fn value_of<'a>(traits: &'a [String], kind: &str) -> Option<&'a str> {
    traits.iter().find_map(|t| {
        t.strip_prefix("print3d:")?
            .strip_prefix(kind)?
            .strip_prefix(':')
            .filter(|v| !v.is_empty())
    })
}

/// Replace a local model card's printing traits, keeping its other traits.
pub fn apply_traits(card: &mut UpdateCard, traits: &[String]) -> bool {
    let mut next: Vec<String> = traits.to_vec();
    for t in &card.pulse.traits {
        if !t.starts_with("print3d:") && !next.contains(t) {
            next.push(t.clone());
        }
    }
    if next == card.pulse.traits {
        return false;
    }
    card.pulse.traits = next;
    true
}

/// Taste traits of the current local models, counting identical copies once.
pub fn local_models(index: &crate::pulse_models::ModelIndex) -> Result<Vec<Vec<String>>, String> {
    let tags = index.visual_tags()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for model in index.models()? {
        if !crate::pulse_models::visual::file_settled(&model.path) {
            continue;
        }
        if !seen.insert((model.hash.clone(), model.format.clone())) {
            continue;
        }
        let traits = model_traits(&model.profile, tags.get(&model.hash));
        if !traits.is_empty() {
            out.push(traits);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub subject: String,
    pub traits: Vec<String>,
    pub score: f64,
}

impl Query {
    pub fn technology(&self) -> Option<PrintTechnology> {
        match value_of(&self.traits, "tech") {
            Some("fdm") => Some(PrintTechnology::Fdm),
            Some("resin") => Some(PrintTechnology::Resin),
            _ => None,
        }
    }
}

fn muted_traits(traits: &[String], signals: &PulseSignals) -> bool {
    traits.iter().any(|t| {
        t.strip_prefix("print3d:")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(_, v)| signals.topic_is_muted(v) || signals.topic_is_muted(t))
    })
}

/// Rank identified local models by how often they occur and by the user's
/// feedback. Muted and disliked subjects are left out.
pub fn queries(models: &[Vec<String>], signals: &PulseSignals) -> Vec<Query> {
    let mut counts: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for traits in models {
        if value_of(traits, "subject").is_some() {
            *counts.entry(traits.clone()).or_default() += 1;
        }
    }
    for (liked, _) in &signals.preferences.liked {
        if let Some(subject) = liked.strip_prefix("print3d:subject:") {
            if !models
                .iter()
                .any(|m| value_of(m, "subject") == Some(subject))
            {
                counts.entry(vec![liked.clone()]).or_insert(1);
            }
        }
    }
    let mut by_subject: BTreeMap<(String, Option<String>), Query> = BTreeMap::new();
    for (traits, count) in counts {
        let Some(subject) = value_of(&traits, "subject") else {
            continue;
        };
        if muted_traits(&traits, signals) {
            continue;
        }
        let subject_key = format!("print3d:subject:{subject}");
        if signals
            .taste_weights
            .get(&subject_key)
            .is_some_and(|w| *w <= card_taste::AVOID_AT)
        {
            continue;
        }
        let learned = card_taste::Taste::score(&signals.taste_weights, &traits);
        let score = (count.min(5) as f64) * 0.2 + learned * 4.0;
        if score < -0.8 {
            continue;
        }
        let key = (
            subject.to_string(),
            value_of(&traits, "tech").map(str::to_string),
        );
        match by_subject.get_mut(&key) {
            Some(existing) => {
                if score > existing.score {
                    let previous = existing.score;
                    *existing = Query {
                        subject: subject.to_string(),
                        traits,
                        score: score + previous.max(0.0) * 0.25,
                    };
                } else {
                    existing.score += score.max(0.0) * 0.25;
                }
            }
            None => {
                by_subject.insert(
                    key,
                    Query {
                        subject: subject.to_string(),
                        traits,
                        score,
                    },
                );
            }
        }
    }
    let mut out: Vec<Query> = by_subject.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.subject.cmp(&b.subject))
    });
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Github,
    Thingiverse,
    MyMiniFactory,
    Cults3d,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Self::Github,
        Self::Thingiverse,
        Self::MyMiniFactory,
        Self::Cults3d,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::Thingiverse => "Thingiverse",
            Self::MyMiniFactory => "MyMiniFactory",
            Self::Cults3d => "Cults3D",
        }
    }

    pub fn configured(self, s: &Settings) -> bool {
        match self {
            Self::Github => true,
            Self::Thingiverse => !s.thingiverse_token.trim().is_empty(),
            Self::MyMiniFactory => !s.myminifactory_key.trim().is_empty(),
            Self::Cults3d => {
                !s.cults3d_username.trim().is_empty() && !s.cults3d_api_key.trim().is_empty()
            }
        }
    }
}

/// A request that may carry credentials. Deliberately has no Debug implementation.
#[derive(Clone)]
pub struct Request {
    pub provider: Provider,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
}

pub const GITHUB_HUBS: [&str; 3] = ["openscad", "cadquery", "gridfinity"];

/// Build one provider request. Missing credentials return an error before any
/// network call.
pub fn request(
    provider: Provider,
    settings: &Settings,
    query: &str,
    hub: &str,
) -> Result<Request, String> {
    if !provider.configured(settings) {
        return Err(format!("{} is not configured", provider.label()));
    }
    let query = normalize(query);
    if query.is_empty() {
        return Err("empty 3D model search".into());
    }
    let enc = query_value(&query);
    let mut req = Request {
        provider,
        url: String::new(),
        headers: vec![("accept".into(), "application/json".into())],
        body: None,
    };
    match provider {
        Provider::Github => {
            let hub = if GITHUB_HUBS.contains(&hub) {
                hub
            } else {
                GITHUB_HUBS[0]
            };
            let q = if contains(&query, hub) {
                format!("topic:{hub} archived:false fork:false is:public")
            } else {
                format!("{query} in:name,description,topics topic:{hub} archived:false fork:false is:public")
            };
            req.url = format!(
                "https://api.github.com/search/repositories?q={}&per_page=10",
                query_value(&q)
            );
            req.headers[0].1 = "application/vnd.github+json".into();
        }
        Provider::Thingiverse => {
            req.url = format!(
                "https://api.thingiverse.com/search/{enc}?type=things&sort=relevant&per_page=10"
            );
            req.headers.push((
                "authorization".into(),
                format!("Bearer {}", settings.thingiverse_token.trim()),
            ));
        }
        Provider::MyMiniFactory => {
            req.url = format!(
                "https://www.myminifactory.com/api/v2/search?q={enc}&per_page=10&key={}",
                query_value(settings.myminifactory_key.trim())
            );
        }
        Provider::Cults3d => {
            let auth = base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                settings.cults3d_username.trim(),
                settings.cults3d_api_key.trim()
            ));
            req.url = "https://cults3d.com/graphql".into();
            req.headers
                .push(("authorization".into(), format!("Basic {auth}")));
            let literal = serde_json::to_string(&query).map_err(|e| e.to_string())?;
            let graphql = format!(
                "{{ creationsSearchBatch(query: {literal}, limit: 20) {{ results {{ \
                 name(locale: EN) url(locale: EN) illustrationImageUrl tags(locale: EN) \
                 creator {{ nick }} price(currency: USD) {{ cents }} }} }} }}"
            );
            req.body = Some(serde_json::json!({ "query": graphql }));
        }
    }
    Ok(req)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Price {
    Free,
    Paid,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchChip {
    pub label: String,
    pub url: String,
}

/// Discovery details saved on a Pulse card for the 3D Prints view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardInfo {
    pub provider: Provider,
    pub creator: String,
    pub price: Price,
    /// 64-bit difference hash of the thumbnail, as hexadecimal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search_chips: Vec<SearchChip>,
    /// Printing features named by the listing, such as multicolor or pre-supported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Discovery {
    pub provider: Provider,
    pub title: String,
    pub creator: String,
    pub url: String,
    pub description: String,
    pub thumbnail: Option<String>,
    pub price: Price,
    pub traits: Vec<String>,
    pub dhash: Option<u64>,
    pub subject: String,
    pub score: f64,
    pub features: Vec<String>,
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn line(raw: &str, max: usize) -> String {
    let plain = crate::pulse_sources::decode_entities(&strip_tags(raw));
    crate::redact::redact_secrets(&plain)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Sites whose pages and images Pulse never fetches automatically.
pub fn outbound_only(url: &str) -> bool {
    const SITES: [&str; 6] = [
        "makerworld.com",
        "makerworld.com.cn",
        "printables.com",
        "thangs.com",
        "crealitycloud.com",
        "makeronline.com",
    ];
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let host = parsed
        .host_str()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    SITES
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")))
}

fn link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (public_http_url(raw) && !outbound_only(raw)).then(|| raw.to_string())
}

fn tag_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    t.as_str()
                        .or_else(|| t.get("name").and_then(Value::as_str))
                        .or_else(|| t.get("tag").and_then(Value::as_str))
                })
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n| n.is_finite())
}

fn numeric_price(v: &Value) -> Price {
    match number(v) {
        Some(0.0) => Price::Free,
        Some(n) if n > 0.0 => Price::Paid,
        _ => Price::Unknown,
    }
}

struct Raw {
    title: String,
    creator: String,
    url: String,
    description: String,
    thumbnail: String,
    tags: Vec<String>,
    price: Price,
}

/// Parse a provider response and apply the free-only default.
pub fn parse(
    provider: Provider,
    body: &str,
    query: &Query,
    settings: &Settings,
) -> Result<Vec<Discovery>, String> {
    let v: Value = serde_json::from_str(body)
        .map_err(|_| format!("{} returned an invalid response", provider.label()))?;
    if provider == Provider::Cults3d
        && v.get("errors")
            .is_some_and(|e| !e.is_null() && e.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err("Cults3D returned a GraphQL error".into());
    }
    let items = match provider {
        Provider::Github | Provider::MyMiniFactory => v.get("items"),
        Provider::Thingiverse => {
            if v.is_array() {
                Some(&v)
            } else {
                v.get("hits")
            }
        }
        Provider::Cults3d => v.pointer("/data/creationsSearchBatch/results"),
    }
    .and_then(Value::as_array)
    .ok_or_else(|| format!("{} returned no model list", provider.label()))?;

    let mut out = Vec::new();
    for item in items {
        let raw = match provider {
            Provider::Github => {
                if item["private"].as_bool() == Some(true)
                    || item["archived"].as_bool() == Some(true)
                    || item["fork"].as_bool() == Some(true)
                {
                    continue;
                }
                Raw {
                    title: text(&item["name"]).replace(['_', '-'], " "),
                    creator: text(&item["owner"]["login"]).into(),
                    url: text(&item["html_url"]).into(),
                    description: text(&item["description"]).into(),
                    thumbnail: String::new(),
                    tags: tag_list(&item["topics"]),
                    price: Price::Free,
                }
            }
            Provider::Thingiverse => {
                let price = if item["is_paid"].as_bool() == Some(true) {
                    Price::Paid
                } else if let Some(p) = item.get("price").filter(|p| !p.is_null()) {
                    numeric_price(p)
                } else {
                    // Thingiverse is the free FDM source.
                    Price::Free
                };
                Raw {
                    title: text(&item["name"]).into(),
                    creator: text(&item["creator"]["name"]).into(),
                    url: text(&item["public_url"]).into(),
                    description: text(&item["description"]).into(),
                    thumbnail: text(&item["thumbnail"]).into(),
                    tags: tag_list(&item["tags"]),
                    price,
                }
            }
            Provider::MyMiniFactory => {
                let price = match item["licenses"].as_array() {
                    Some(licenses) if !licenses.is_empty() => {
                        let store = licenses.iter().find(|l| text(&l["type"]) == "store");
                        match store {
                            Some(l) => match l["value"].as_bool() {
                                Some(true) => Price::Paid,
                                Some(false) => Price::Free,
                                None => Price::Unknown,
                            },
                            None => Price::Free,
                        }
                    }
                    _ => Price::Unknown,
                };
                let images = item["images"].as_array();
                let image = images.and_then(|a| {
                    a.iter()
                        .find(|i| i["is_primary"].as_bool() == Some(true))
                        .or_else(|| a.first())
                });
                let thumbnail = image
                    .map(|i| {
                        let t = text(&i["thumbnail"]["url"]);
                        if t.is_empty() {
                            text(&i["standard"]["url"])
                        } else {
                            t
                        }
                    })
                    .unwrap_or("");
                let creator = text(&item["designer"]["username"]);
                Raw {
                    title: text(&item["name"]).into(),
                    creator: if creator.is_empty() {
                        text(&item["designer"]["name"]).into()
                    } else {
                        creator.into()
                    },
                    url: text(&item["url"]).into(),
                    description: text(&item["description"]).into(),
                    thumbnail: thumbnail.into(),
                    tags: tag_list(&item["tags"]),
                    price,
                }
            }
            Provider::Cults3d => {
                let price = match item.get("price") {
                    Some(Value::Null) => Price::Free,
                    Some(p) => numeric_price(&p["cents"]),
                    None => Price::Unknown,
                };
                Raw {
                    title: text(&item["name"]).into(),
                    creator: text(&item["creator"]["nick"]).into(),
                    url: text(&item["url"]).into(),
                    description: String::new(),
                    thumbnail: text(&item["illustrationImageUrl"]).into(),
                    tags: tag_list(&item["tags"]),
                    price,
                }
            }
        };
        if !settings.include_paid && raw.price != Price::Free {
            continue;
        }
        let title = line(&raw.title, 120);
        let Some(url) = link(&raw.url) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        let description = line(&raw.description, 280);
        let combined = normalize(&format!("{title} {description} {}", raw.tags.join(" ")));
        let mut traits = Vec::new();
        traits.extend(make_trait("subject", &query.subject));
        if let Some(style) = value_of(&query.traits, "style") {
            // Only record a style when the result itself names it.
            if contains(&combined, style) {
                traits.extend(make_trait("style", style));
            }
        }
        let tech = detect_tech(&combined).or(match provider {
            Provider::Thingiverse => Some(PrintTechnology::Fdm),
            Provider::MyMiniFactory => Some(PrintTechnology::Resin),
            Provider::Github | Provider::Cults3d => query.technology(),
        });
        if let Some(tech) = tech {
            traits.extend(make_trait("tech", tech_name(tech)));
        }
        out.push(Discovery {
            provider,
            title,
            creator: line(&raw.creator, 80),
            url,
            description,
            thumbnail: link(&raw.thumbnail),
            price: raw.price,
            traits,
            dhash: None,
            subject: query.subject.clone(),
            score: query.score,
            features: view::features(&format!(
                "{} {} {}",
                raw.title,
                raw.description,
                raw.tags.join(" ")
            )),
        });
    }
    Ok(out)
}

pub fn fetch(
    provider: Provider,
    settings: &Settings,
    query: &Query,
    hub: &str,
    send: &mut dyn FnMut(&Request) -> Result<String, String>,
) -> Result<Vec<Discovery>, String> {
    let req = request(provider, settings, &query.subject, hub)?;
    let body = send(&req)?;
    parse(provider, &body, query, settings)
}

/// Difference hash: 8 rows of 9 grayscale pixels, one bit per horizontal pair.
/// A uniform image carries no distinguishing detail and has no hash.
pub fn dhash(pixels: &[[u8; 9]; 8]) -> Option<u64> {
    let mut hash = 0u64;
    let mut bit = 0;
    let first = pixels[0][0];
    let mut uniform = true;
    for row in pixels {
        for x in 0..8 {
            if row[x] > row[x + 1] {
                hash |= 1 << bit;
            }
            bit += 1;
            uniform &= row[x] == first && row[x + 1] == first;
        }
    }
    (!uniform).then_some(hash)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fingerprint {
    pub url: String,
    pub title_creator: Option<String>,
    pub dhash: Option<u64>,
}

fn title_creator(title: &str, creator: &str) -> Option<String> {
    let title = normalize(title);
    let creator = normalize(creator);
    (!title.is_empty() && !creator.is_empty()).then(|| format!("{title}\n{creator}"))
}

impl Fingerprint {
    pub fn of(d: &Discovery) -> Self {
        Self {
            url: canonical_url(&d.url),
            title_creator: title_creator(&d.title, &d.creator),
            dhash: d.dhash,
        }
    }

    pub fn matches(&self, other: &Self) -> bool {
        (!self.url.is_empty() && self.url == other.url)
            || (self.title_creator.is_some() && self.title_creator == other.title_creator)
            || matches!((self.dhash, other.dhash), (Some(a), Some(b)) if (a ^ b).count_ones() <= DHASH_DISTANCE)
    }
}

/// Keep the first of each model, dropping cross-posts and previously seen ones.
pub fn dedupe(items: Vec<Discovery>, seen: &[Fingerprint]) -> Vec<Discovery> {
    let mut kept: Vec<Fingerprint> = seen.to_vec();
    let mut out = Vec::new();
    for item in items {
        let fp = Fingerprint::of(&item);
        if kept.iter().any(|k| k.matches(&fp)) {
            continue;
        }
        kept.push(fp);
        out.push(item);
    }
    out
}

/// Links the user can open to search sites that Pulse does not fetch.
pub fn search_chips(traits: &[String]) -> Vec<SearchChip> {
    let Some(subject) = value_of(traits, "subject") else {
        return Vec::new();
    };
    let subject = normalize(subject);
    if subject.is_empty() || !crate::redact::is_plain_text(&subject) {
        return Vec::new();
    }
    let q = query_value(&subject);
    [
        (
            "MakerWorld",
            format!("https://makerworld.com/en/search/models?keyword={q}"),
        ),
        (
            "Printables",
            format!("https://www.printables.com/search/models?q={q}"),
        ),
        ("Thangs", format!("https://thangs.com/search/{q}?scope=all")),
        (
            "Creality Cloud",
            format!(
                "https://www.crealitycloud.com/search/models?q={q}&search_type=2&search_source=1"
            ),
        ),
        (
            "MakerOnline",
            format!("https://www.makeronline.com/en/search/modelList?keyword={q}"),
        ),
    ]
    .into_iter()
    .map(|(label, url)| SearchChip {
        label: label.into(),
        url,
    })
    .collect()
}

pub fn allowed(d: &Discovery, settings: &Settings, signals: &PulseSignals) -> bool {
    if !settings.include_paid && d.price != Price::Free {
        return false;
    }
    if muted_traits(&d.traits, signals) {
        return false;
    }
    let hay = format!("{} {} {}", d.title, d.description, d.subject);
    if signals.topic_is_muted(&hay) {
        return false;
    }
    card_taste::Taste::score(&signals.taste_weights, &d.traits) > card_taste::HIDE_AT
}

pub fn discovery_card(d: &Discovery, now_ms: u64) -> UpdateCard {
    let source_id = format!("source:print3d:{}", canonical_url(&d.url));
    let price = match d.price {
        Price::Free => "Free",
        Price::Paid => "Paid",
        Price::Unknown => "Price unknown",
    };
    let mut body = if d.creator.is_empty() {
        format!("{price}.")
    } else {
        format!("{price}, by {}.", d.creator)
    };
    if !d.description.is_empty() {
        body.push(' ');
        body.push_str(&d.description);
    }
    let mut card = digest_card(&source_id, &d.title, &body, now_ms);
    card.citations = vec![d.url.clone()];
    card.pulse.source_name = Some(d.provider.label().into());
    card.pulse.because = Some(d.subject.clone());
    card.why = Some(format!(
        "Because you have a model identified as {}.",
        d.subject
    ));
    card.pulse.image_urls = d.thumbnail.iter().cloned().collect();
    card.pulse.traits = d.traits.clone();
    card.pulse.print3d = Some(CardInfo {
        provider: d.provider,
        creator: d.creator.clone(),
        price: d.price,
        thumbnail_hash: d.dhash.map(|h| format!("{h:016x}")),
        search_chips: search_chips(&d.traits),
        features: d.features.clone(),
    });
    card
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub last_run_ms: u64,
    pub runs: u64,
    pub seen: Vec<Fingerprint>,
    pub errors: Vec<String>,
}

impl State {
    pub fn load(config_dir: &Path) -> Self {
        std::fs::read(config_dir.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        crate::pulse_writer::write_atomic(&config_dir.join(STATE_FILE), &text)
    }

    pub fn due(&self, now_ms: u64) -> bool {
        self.last_run_ms == 0
            || now_ms < self.last_run_ms
            || now_ms - self.last_run_ms >= INTERVAL_MS
    }

    pub fn remember(&mut self, fp: Fingerprint) {
        self.seen.push(fp);
        if self.seen.len() > SEEN_MAX {
            let extra = self.seen.len() - SEEN_MAX;
            self.seen.drain(..extra);
        }
    }
}

/// Fingerprints of discovery cards already in the feed, including dismissed ones.
pub fn card_fingerprints(cards: &[UpdateCard]) -> Vec<Fingerprint> {
    cards
        .iter()
        .filter_map(|c| {
            let info = c.pulse.print3d.as_ref()?;
            Some(Fingerprint {
                url: c
                    .citations
                    .first()
                    .map(|u| canonical_url(u))
                    .unwrap_or_default(),
                title_creator: title_creator(&c.title, &info.creator),
                dhash: info
                    .thumbnail_hash
                    .as_deref()
                    .and_then(|h| u64::from_str_radix(h, 16).ok()),
            })
        })
        .collect()
}

/// Choose the query for each provider. The first run uses the best match;
/// later runs rotate through the leading queries.
pub fn plan(
    queries: &[Query],
    settings: &Settings,
    github: bool,
    run: u64,
) -> Vec<(Provider, Query, &'static str)> {
    let mut out = Vec::new();
    for provider in Provider::ALL {
        if !provider.configured(settings) || (provider == Provider::Github && !github) {
            continue;
        }
        let eligible: Vec<&Query> = queries
            .iter()
            .filter(|q| match provider {
                Provider::Thingiverse => q.technology() != Some(PrintTechnology::Resin),
                Provider::MyMiniFactory => q.technology() != Some(PrintTechnology::Fdm),
                Provider::Github | Provider::Cults3d => true,
            })
            .take(4)
            .collect();
        if eligible.is_empty() {
            continue;
        }
        let q = eligible[(run % eligible.len() as u64) as usize].clone();
        if provider == Provider::Github {
            let mut hubs = Vec::new();
            if contains(&q.subject, "gridfinity") {
                hubs.push("gridfinity");
            }
            for hub in GITHUB_HUBS {
                if !hubs.contains(&hub) {
                    hubs.push(hub);
                }
            }
            for hub in hubs {
                out.push((provider, q.clone(), hub));
            }
        } else {
            out.push((provider, q, ""));
        }
    }
    out
}

/// Fetch every planned source. One failing source does not stop the others.
pub fn discover(
    queries: &[Query],
    settings: &Settings,
    github: bool,
    run: u64,
    signals: &PulseSignals,
    send: &mut dyn FnMut(&Request) -> Result<String, String>,
) -> (Vec<Discovery>, Vec<String>) {
    let mut groups: Vec<Vec<Discovery>> = Vec::new();
    let mut errors = Vec::new();
    let mut github_limited = false;
    for (provider, query, hub) in plan(queries, settings, github, run) {
        if provider == Provider::Github && github_limited {
            continue;
        }
        match fetch(provider, settings, &query, hub, send) {
            Ok(mut items) => {
                items.retain(|d| allowed(d, settings, signals));
                for d in &mut items {
                    d.score = query.score
                        + card_taste::Taste::score(&signals.taste_weights, &d.traits) * 2.0;
                }
                groups.push(items);
            }
            Err(e) => {
                if provider == Provider::Github
                    && (e.contains("HTTP 403") || e.contains("HTTP 429"))
                {
                    github_limited = true;
                }
                errors.push(format!("{}: {e}", provider.label()));
            }
        }
    }
    // Interleave sources so one provider does not fill the whole run.
    let mut out = Vec::new();
    let longest = groups.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for g in &groups {
            if let Some(d) = g.get(i) {
                out.push(d.clone());
            }
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut urls = HashSet::new();
    out.retain(|d| urls.insert(canonical_url(&d.url)));
    (out, errors)
}

#[path = "pulse_print3d_view.rs"]
pub mod view;

#[cfg(test)]
#[path = "pulse_print3d_tests.rs"]
mod tests;
