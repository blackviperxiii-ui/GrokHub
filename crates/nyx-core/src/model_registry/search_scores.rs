//! Sourced search scores for preset models (`data/model_search_scores.toml`).
//!
//! Fills [`CapabilityScores::search`] when a listing, pin or profile left it
//! unknown. A missing row stays unknown — never invents 0. See the Search
//! scores section in `docs/model-profiles.md`.

use std::sync::OnceLock;

use serde::Deserialize;

use super::builtin;
use super::record::model_id_stem;

const BUNDLED: &str = include_str!("../../data/model_search_scores.toml");
pub const SCHEMA: u32 = 1;

/// One sourced search score.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchScore {
    /// Cloud wire id (`grok-4.7`, `claude-sonnet-5.5`, …) or local catalog id.
    pub key: String,
    /// Web search and research, 0–100.
    pub search: u8,
    /// URL that backs the score.
    pub source: String,
    /// Day the source was checked (`YYYY-MM-DD`).
    pub verified: String,
    /// Judgment (tool-calling without native search) vs a provider's native tool.
    #[serde(default)]
    pub estimate: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doc {
    schema: u32,
    #[serde(default)]
    model: Vec<SearchScore>,
}

/// Parse a search-scores document.
pub fn parse(text: &str) -> Result<Vec<SearchScore>, String> {
    let doc: Doc = toml::from_str(text).map_err(|e| e.to_string())?;
    if doc.schema != SCHEMA {
        return Err(format!("schema {} (this build reads {SCHEMA})", doc.schema));
    }
    Ok(doc.model)
}

fn bundled_rows() -> &'static [SearchScore] {
    static ROWS: OnceLock<Vec<SearchScore>> = OnceLock::new();
    ROWS.get_or_init(|| parse(BUNDLED).unwrap_or_default())
}

/// Every bundled search-score row.
pub fn all() -> &'static [SearchScore] {
    bundled_rows()
}

/// Exact key lookup (`grok-4.7`, a local catalog id, …).
pub fn get(key: &str) -> Option<&'static SearchScore> {
    let key = key.trim();
    bundled_rows()
        .iter()
        .find(|r| r.key.eq_ignore_ascii_case(key))
}

/// The search score for a registry or catalog id, or `None` when unknown.
///
/// Cloud ids reuse the profile candidate forms (`anthropic/claude-sonnet-5-5`
/// → `claude-sonnet-5.5`). Local catalog ids match exactly.
pub fn for_id(id: &str) -> Option<u8> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    if let Some(row) = get(id) {
        return Some(row.search);
    }
    let mapped = builtin::profile_lookup_id(id);
    if mapped != id {
        if let Some(row) = get(&mapped) {
            return Some(row.search);
        }
    }
    // Same candidate walk the profiles use, against our keys only.
    let wire = super::discover::split_provider_model(&mapped).map_or(mapped.as_str(), |(_, m)| m);
    let wire = wire.to_ascii_lowercase();
    let mut names = vec![mapped.to_ascii_lowercase(), wire.clone()];
    let last = wire.rsplit('/').next().unwrap_or(&wire).to_string();
    for base in [wire, last] {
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
            if !names.contains(&c) {
                names.push(c);
            }
        }
    }
    for c in names {
        if let Some(row) = get(&c) {
            return Some(row.search);
        }
    }
    // Profile alias: grok-code-fast → grok-code-fast-1.
    if let Some(p) = builtin::get(id) {
        return get(&p.key).map(|r| r.search);
    }
    if let Some(fam) = builtin::openai_family_key(id) {
        return get(&fam).map(|r| r.search);
    }
    None
}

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

fn dotted_version(id: &str) -> Option<String> {
    let (head, minor) = id.rsplit_once('-')?;
    let (stem, major) = head.rsplit_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{stem}-{major}.{minor}"))
}

/// Fill `search` from the bundled table when it is still unknown.
pub fn fill_search(search: &mut Option<u8>, id: &str) {
    if search.is_none() {
        *search = for_id(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_setup::{self, ModelKind};
    use crate::model_registry::builtin;

    #[test]
    fn the_bundled_file_parses_and_every_row_is_sound() {
        let rows = all();
        assert!(!rows.is_empty(), "expected search score rows");
        let mut keys = std::collections::BTreeSet::new();
        let profile_keys: std::collections::BTreeSet<String> =
            builtin::bundled().iter().map(|p| p.key.clone()).collect();
        let local_ids: std::collections::BTreeSet<&str> =
            local_setup::local_models().iter().map(|m| m.id).collect();
        for r in rows {
            assert!(keys.insert(r.key.clone()), "duplicate key {}", r.key);
            assert!(
                r.search <= 100,
                "{}: search {} out of range",
                r.key,
                r.search
            );
            assert!(
                r.source.starts_with("https://"),
                "{}: source must be an https URL",
                r.key
            );
            assert_eq!(r.verified.len(), 10, "{}: verified {}", r.key, r.verified);
            assert!(
                profile_keys.contains(&r.key) || local_ids.contains(r.key.as_str()),
                "{}: orphan key (not in profiles or local catalog)",
                r.key
            );
        }
    }

    #[test]
    fn coverage_lists_models_without_a_search_row() {
        let scored: std::collections::BTreeSet<&str> =
            all().iter().map(|r| r.key.as_str()).collect();
        let mut missing = Vec::new();
        for p in builtin::bundled() {
            if !scored.contains(p.key.as_str()) {
                missing.push(format!("cloud:{}", p.key));
            }
        }
        for m in local_setup::local_models() {
            if matches!(m.kind, ModelKind::Chat | ModelKind::Big) && !scored.contains(m.id) {
                missing.push(format!("local:{}", m.id));
            }
        }
        // Informational: never fails. Prints so a PR body can note gaps.
        eprintln!(
            "search-score coverage: {} scored, {} chat/cloud without a row: {missing:?}",
            scored.len(),
            missing.len()
        );
    }

    #[test]
    fn for_id_matches_provider_forms_and_leaves_unknown_alone() {
        assert_eq!(for_id("grok-4.7"), Some(96));
        assert_eq!(for_id("anthropic/claude-sonnet-5-5"), Some(93));
        assert_eq!(for_id("openrouter/anthropic/claude-sonnet-5.5"), Some(93));
        assert_eq!(
            for_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"),
            Some(55)
        );
        assert_eq!(for_id("acme/never-heard-of-it"), None);
        assert_eq!(for_id("local:tiny"), None);
        assert_eq!(for_id("openai/gpt-6.1-sol"), for_id("chatgpt/gpt-6.1-sol"));
        assert!(for_id("openai/gpt-6.1-sol").is_some());
        assert_eq!(
            for_id("google/gemini-4-argon"),
            get("google/gemini-4-argon").map(|r| r.search)
        );
        assert_eq!(
            for_id("chatgpt/gpt-6.3-astra"),
            for_id("openai/gpt-6.3-astra")
        );
        assert!(for_id("openai/gpt-6.3-astra").is_some());
    }

    #[test]
    fn fill_search_only_when_unknown() {
        let mut known = Some(12u8);
        fill_search(&mut known, "grok-4.7");
        assert_eq!(known, Some(12));
        let mut unknown = None;
        fill_search(&mut unknown, "grok-4.7");
        assert_eq!(unknown, Some(96));
    }
}
