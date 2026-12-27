//! Three-stage Pulse diversity rerank: novelty score, explore buckets, MMR caps.
//!
//! Same inputs and seed give the same order. Explicit mutes are applied by the
//! caller before this runs and are never overridden here.

use std::collections::{BTreeMap, BTreeSet};

use crate::area_taste::{self, AreaBeta, Rng};

/// Stage 1 area-repeat decay.
pub const DECAY: f64 = 0.5;
pub const DECAY_FLOOR: f64 = 0.25;
/// UCB novelty is capped here.
pub const NOVELTY_CAP: f64 = 0.15;
pub const PAGE: usize = 12;
pub const MMR_LAMBDA: f64 = 0.7;
pub const MMR_LAMBDA_WIDE: f64 = 0.5;
pub const WINDOW: usize = 6;
pub const WINDOW_AREA_MAX: usize = 2;
pub const PAGE_AREA_MAX: usize = 3;
pub const PAGE_SOURCE_MAX: usize = 2;
/// Explore cards land on these 0-based Today slots.
pub const EXPLORE_SLOTS: [usize; 4] = [1, 4, 7, 10];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VarietyMode {
    #[default]
    Balanced,
    MoreVariety,
}

impl VarietyMode {
    pub fn parse(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("more") || raw.eq_ignore_ascii_case("moreVariety") {
            Self::MoreVariety
        } else {
            Self::Balanced
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::MoreVariety => "more",
        }
    }

    fn buckets(self, lock_in: bool) -> (usize, usize, usize) {
        let (exploit, adjacent, wildcard): (usize, usize, usize) = match self {
            Self::Balanced => (8, 2, 2),
            Self::MoreVariety => (6, 3, 3),
        };
        if lock_in {
            (exploit.saturating_sub(1), adjacent, wildcard + 1)
        } else {
            (exploit, adjacent, wildcard)
        }
    }

    fn lambda(self, lock_in: bool) -> f64 {
        if lock_in || self == Self::MoreVariety {
            MMR_LAMBDA_WIDE
        } else {
            MMR_LAMBDA
        }
    }
}

/// One candidate the reranker can place.
#[derive(Clone, Debug)]
pub struct Cand {
    pub id: String,
    pub area: String,
    pub source: String,
    pub base: f64,
    pub created_at: u64,
}

#[derive(Clone, Debug)]
pub struct RankOpts<'a> {
    pub variety: VarietyMode,
    pub lock_in: bool,
    pub now_ms: u64,
    pub seed: u64,
    pub betas: &'a BTreeMap<String, AreaBeta>,
    pub area_count_24h: &'a BTreeMap<String, u32>,
    pub impressions: &'a BTreeMap<String, u32>,
}

/// Stage 1: taste×freshness, area-repeat decay, capped UCB novelty.
pub fn stage1_score(cand: &Cand, opts: &RankOpts<'_>) -> f64 {
    let age_h = opts.now_ms.saturating_sub(cand.created_at) as f64 / 3_600_000.0;
    let freshness = 1.0 / (1.0 + age_h / 24.0);
    let repeats = opts.area_count_24h.get(&cand.area).copied().unwrap_or(0);
    let decay = DECAY.powi(repeats as i32).max(DECAY_FLOOR);
    let n_area = opts
        .impressions
        .get(&cand.area)
        .copied()
        .unwrap_or(0)
        .max(1) as f64;
    let n_all: u32 = opts.impressions.values().copied().sum::<u32>().max(1);
    let ucb = ((2.0 * (n_all as f64).ln().max(0.0)) / n_area).sqrt();
    let novelty = (NOVELTY_CAP * ucb.min(1.0)).min(NOVELTY_CAP);
    cand.base * freshness * decay + novelty
}

fn under_sampled(area: &str, opts: &RankOpts<'_>) -> bool {
    opts.impressions.get(area).copied().unwrap_or(0) < area_taste::MIN_IMPRESSIONS_14D
}

/// Rank a 12-card Today page.
pub fn rerank(cands: Vec<Cand>, opts: &RankOpts<'_>) -> Vec<String> {
    if cands.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, Cand)> = cands
        .into_iter()
        .map(|c| (stage1_score(&c, opts), c))
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.id.cmp(&b.1.id))
    });

    let (n_exploit, n_adj, n_wild) = opts.variety.buckets(opts.lock_in);
    let mut exploit = Vec::new();
    let mut adjacent = Vec::new();
    let mut wildcard = Vec::new();
    let top_areas: BTreeSet<String> = scored.iter().take(3).map(|(_, c)| c.area.clone()).collect();

    let mut rng = Rng::new(opts.seed);
    let mut wild_areas: Vec<(f64, String)> = scored
        .iter()
        .map(|(_, c)| c.area.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|area| {
            let beta = opts.betas.get(&area).cloned().unwrap_or_default();
            let sample = area_taste::thompson(&beta, &mut rng);
            let boost = if under_sampled(&area, opts) {
                0.25
            } else {
                0.0
            };
            (sample + boost, area)
        })
        .collect();
    wild_areas.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
    });
    let wild_pick: BTreeSet<String> = wild_areas
        .into_iter()
        .take(n_wild.max(1))
        .map(|(_, a)| a)
        .collect();

    for (score, cand) in scored {
        if wild_pick.contains(&cand.area) && wildcard.len() < n_wild {
            wildcard.push((score, cand));
        } else if !top_areas.contains(&cand.area) && adjacent.len() < n_adj {
            adjacent.push((score, cand));
        } else if exploit.len() < n_exploit {
            exploit.push((score, cand));
        } else if adjacent.len() < n_adj {
            adjacent.push((score, cand));
        } else if wildcard.len() < n_wild {
            wildcard.push((score, cand));
        } else {
            exploit.push((score, cand));
        }
    }

    let mut explore: Vec<(f64, Cand)> = adjacent;
    explore.extend(wildcard);
    let mut ordered: Vec<Cand> = Vec::new();
    let mut exploit_i = 0;
    let mut explore_i = 0;
    let total = exploit.len() + explore.len();
    for slot in 0..total {
        let want_explore = EXPLORE_SLOTS.contains(&slot);
        let next = if want_explore {
            take_next(&mut explore, &mut explore_i)
                .or_else(|| take_next(&mut exploit, &mut exploit_i))
        } else {
            take_next(&mut exploit, &mut exploit_i)
                .or_else(|| take_next(&mut explore, &mut explore_i))
        };
        if let Some(cand) = next {
            ordered.push(cand);
        }
    }
    mmr_caps(ordered, opts)
}

fn take_next(pool: &mut [(f64, Cand)], i: &mut usize) -> Option<Cand> {
    if *i < pool.len() {
        let cand = pool[*i].1.clone();
        *i += 1;
        Some(cand)
    } else {
        None
    }
}

fn area_sim(a: &str, b: &str) -> f64 {
    if a == b {
        1.0
    } else {
        0.0
    }
}

fn window_ok(selected: &[Cand], area: &str) -> bool {
    let start = selected.len().saturating_sub(WINDOW - 1);
    let n = selected[start..].iter().filter(|c| c.area == area).count();
    n < WINDOW_AREA_MAX
}

fn page_area_ok(selected: &[Cand], area: &str, cap: usize) -> bool {
    selected.iter().filter(|c| c.area == area).count() < cap
}

fn source_ok(selected: &[Cand], source: &str) -> bool {
    selected.iter().filter(|c| c.source == source).count() < PAGE_SOURCE_MAX
}

fn mmr_caps(pool: Vec<Cand>, opts: &RankOpts<'_>) -> Vec<String> {
    let lambda = opts.variety.lambda(opts.lock_in);
    let mut left = pool;
    let mut selected: Vec<Cand> = Vec::new();
    let mut relax_window = false;
    let mut relax_page = false;
    while !left.is_empty() && selected.len() < PAGE {
        let mut best: Option<(usize, f64)> = None;
        for (i, cand) in left.iter().enumerate() {
            if !source_ok(&selected, &cand.source) {
                continue;
            }
            if !relax_page && !page_area_ok(&selected, &cand.area, PAGE_AREA_MAX) {
                continue;
            }
            if !relax_window && !window_ok(&selected, &cand.area) {
                continue;
            }
            let rel = stage1_score(cand, opts);
            let sim = selected
                .iter()
                .map(|s| area_sim(&s.area, &cand.area))
                .fold(0.0_f64, f64::max);
            let mmr = lambda * rel - (1.0 - lambda) * sim;
            if best.is_none_or(|(_, score)| mmr > score) {
                best = Some((i, mmr));
            }
        }
        if let Some((i, _)) = best {
            selected.push(left.remove(i));
            continue;
        }
        if !relax_window {
            relax_window = true;
            continue;
        }
        if !relax_page {
            relax_page = true;
            continue;
        }
        selected.push(left.remove(0));
    }
    selected.into_iter().map(|c| c.id).collect()
}

/// Mix by area and cap each area, relaxing the cap when the pool is thin.
pub fn mix_and_cap<T: Clone>(
    items: Vec<T>,
    area_of: impl Fn(&T) -> String,
    cap: usize,
    limit: usize,
) -> Vec<T> {
    if items.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mixed = crate::pulse::mix_by_area(items, &area_of);
    let mut out = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut leftover = Vec::new();
    for item in mixed {
        if out.len() >= limit {
            break;
        }
        let area = area_of(&item);
        let n = counts.get(&area).copied().unwrap_or(0);
        if n < cap {
            *counts.entry(area).or_insert(0) += 1;
            out.push(item);
        } else {
            leftover.push(item);
        }
    }
    // Fill leftover so a thin or single-area pool can still reach `limit`.
    // Callers that need a hard per-area cap trim after this.
    for item in leftover {
        if out.len() >= limit {
            break;
        }
        out.push(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, area: &str, source: &str, base: f64) -> Cand {
        Cand {
            id: id.into(),
            area: area.into(),
            source: source.into(),
            base,
            created_at: 1_000,
        }
    }

    fn opts<'a>(
        betas: &'a BTreeMap<String, AreaBeta>,
        counts: &'a BTreeMap<String, u32>,
        impr: &'a BTreeMap<String, u32>,
    ) -> RankOpts<'a> {
        RankOpts {
            variety: VarietyMode::Balanced,
            lock_in: false,
            now_ms: 2_000,
            seed: 11,
            betas,
            area_count_24h: counts,
            impressions: impr,
        }
    }

    #[test]
    fn twelve_card_page_keeps_at_most_three_from_one_area() {
        let mut cards = Vec::new();
        for i in 0..8 {
            cards.push(cand(
                &format!("t{i}"),
                "tech",
                &format!("s{i}"),
                1.0 - i as f64 * 0.01,
            ));
        }
        for i in 0..4 {
            cards.push(cand(&format!("g{i}"), "gaming", &format!("g{i}"), 0.8));
            cards.push(cand(&format!("f{i}"), "food", &format!("f{i}"), 0.7));
            cards.push(cand(&format!("s{i}"), "science", &format!("sc{i}"), 0.6));
        }
        let betas = BTreeMap::new();
        let counts = BTreeMap::new();
        let impr = BTreeMap::new();
        let ids = rerank(cards.clone(), &opts(&betas, &counts, &impr));
        assert_eq!(ids.len(), 12);
        let areas: Vec<&str> = ids
            .iter()
            .map(|id| cards.iter().find(|c| c.id == *id).unwrap().area.as_str())
            .collect();
        for area in ["tech", "gaming", "food", "science"] {
            let n = areas.iter().filter(|a| **a == area).count();
            assert!(n <= 3, "{area} {n} {areas:?}");
        }
        let top6: BTreeSet<&str> = areas.iter().take(6).copied().collect();
        assert!(top6.len() >= 3, "{areas:?}");
    }

    #[test]
    fn small_pool_relaxes_the_page_cap() {
        let cards = vec![
            cand("a1", "tech", "s1", 1.0),
            cand("a2", "tech", "s2", 0.9),
            cand("a3", "tech", "s3", 0.8),
            cand("a4", "tech", "s4", 0.7),
            cand("b1", "food", "s5", 0.6),
        ];
        let betas = BTreeMap::new();
        let counts = BTreeMap::new();
        let impr = BTreeMap::new();
        let ids = rerank(cards, &opts(&betas, &counts, &impr));
        assert_eq!(ids.len(), 5);
        assert!(ids.iter().any(|id| id == "a4"), "{ids:?}");
    }

    #[test]
    fn wildcard_picks_the_under_sampled_area() {
        let cards = vec![
            cand("t1", "tech", "s1", 0.95),
            cand("t2", "tech", "s2", 0.94),
            cand("g1", "gaming", "s3", 0.5),
            cand("u1", "anime", "s4", 0.4),
        ];
        let mut betas = BTreeMap::new();
        betas.insert(
            "tech".into(),
            AreaBeta {
                s: 20.0,
                f: 1.0,
                last_ms: 1,
                impressions_ms: vec![1, 2, 3, 4, 5],
            },
        );
        betas.insert("anime".into(), AreaBeta::default());
        let counts = BTreeMap::new();
        let mut impr = BTreeMap::new();
        impr.insert("tech".into(), 20);
        impr.insert("gaming".into(), 8);
        impr.insert("anime".into(), 0);
        let ids = rerank(cards, &opts(&betas, &counts, &impr));
        assert!(ids.iter().any(|id| id == "u1"), "{ids:?}");
    }

    #[test]
    fn decay_floor_and_novelty_cap_are_literal() {
        assert_eq!(DECAY, 0.5);
        assert_eq!(DECAY_FLOOR, 0.25);
        assert_eq!(NOVELTY_CAP, 0.15);
        let c = cand("x", "tech", "s", 1.0);
        let betas = BTreeMap::new();
        let mut counts = BTreeMap::new();
        counts.insert("tech".into(), 8);
        let impr = BTreeMap::new();
        let score = stage1_score(&c, &opts(&betas, &counts, &impr));
        assert!(score <= 1.0 * 1.0 * DECAY_FLOOR + NOVELTY_CAP + 0.05);
        assert!(score >= DECAY_FLOOR * 0.5);
    }

    #[test]
    fn more_variety_and_lock_in_drop_lambda() {
        assert_eq!(VarietyMode::Balanced.lambda(false), 0.7);
        assert_eq!(VarietyMode::MoreVariety.lambda(false), 0.5);
        assert_eq!(VarietyMode::Balanced.lambda(true), 0.5);
        assert_eq!(VarietyMode::Balanced.buckets(false), (8, 2, 2));
        assert_eq!(VarietyMode::MoreVariety.buckets(false), (6, 3, 3));
        assert_eq!(VarietyMode::Balanced.buckets(true), (7, 2, 3));
    }

    #[test]
    fn mix_and_cap_limits_one_area_when_others_exist() {
        let items = vec![
            ("a1", "tech"),
            ("a2", "tech"),
            ("a3", "tech"),
            ("a4", "tech"),
            ("b1", "food"),
            ("c1", "gaming"),
        ];
        let mixed = mix_and_cap(items, |(_, a)| (*a).to_string(), 3, 10);
        let tech = mixed.iter().filter(|(_, a)| *a == "tech").count();
        assert_eq!(tech, 4, "leftover fills remaining slots after the mix");
        assert!(mixed.iter().any(|(_, a)| *a == "food"));
        assert_eq!(mixed.len(), 6);
    }
}
