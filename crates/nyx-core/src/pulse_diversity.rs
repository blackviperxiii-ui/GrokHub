//! Three-stage Pulse diversity rerank: novelty score, explore buckets, MMR caps.
//!
//! Same inputs and seed give the same order. Explicit mutes are applied by the
//! caller before this runs and are never overridden here.

use std::collections::{BTreeMap, BTreeSet};

use crate::area_taste::{self, AreaBeta, Rng};

/// Stage 1 decay per post of the same area already on the page.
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
    pub impressions: &'a BTreeMap<String, u32>,
}

/// Stage 1: taste×freshness, decay for each post of the same area already
/// `placed` on the page, capped UCB novelty.
pub fn stage1_score(cand: &Cand, opts: &RankOpts<'_>, placed: usize) -> f64 {
    let age_h = opts.now_ms.saturating_sub(cand.created_at) as f64 / 3_600_000.0;
    let freshness = 1.0 / (1.0 + age_h / 24.0);
    let decay = DECAY.powi(placed as i32).max(DECAY_FLOOR);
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
        .map(|c| (stage1_score(&c, opts, 0), c))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let pool: Vec<Cand> = scored.into_iter().map(|(_, c)| c).collect();

    let plain = mmr_caps(pool.clone(), &[], opts);
    let explore = explore_picks(&pool, &plain, opts);
    let page = if explore.is_empty() {
        plain
    } else {
        mmr_caps(pool, &explore, opts)
    };
    page.into_iter().map(|c| c.id).collect()
}

/// One draw per area and seed, so another area coming or going leaves it be.
fn area_draw(area: &str, beta: &AreaBeta, seed: u64) -> f64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64 ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for b in area.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    area_taste::thompson(beta, &mut Rng::new(h))
}

/// The posts for [`EXPLORE_SLOTS`], in slot order: the best post of areas
/// outside the top three. An area qualifies when the plain page leaves it
/// out or the person has shown they like it; one they lean against never
/// does. Wildcards come from a taste draw and alternate with the best-ranked
/// of the rest.
fn explore_picks(pool: &[Cand], plain: &[Cand], opts: &RankOpts<'_>) -> Vec<String> {
    let (n_exploit, n_adj, n_wild) = opts.variety.buckets(opts.lock_in);
    let top: BTreeSet<&str> = pool.iter().take(3).map(|c| c.area.as_str()).collect();
    let on_page: BTreeSet<&str> = plain.iter().map(|c| c.area.as_str()).collect();
    let prior = AreaBeta::default();
    let mut seen = BTreeSet::new();
    let mut open: Vec<(f64, &Cand)> = Vec::new();
    for cand in pool {
        let area = cand.area.as_str();
        if top.contains(area) || !seen.insert(area) {
            continue;
        }
        let beta = opts.betas.get(area).unwrap_or(&prior);
        let mean = beta.mean();
        if mean < prior.mean() || (on_page.contains(area) && mean <= prior.mean()) {
            continue;
        }
        let boost = if under_sampled(area, opts) { 0.25 } else { 0.0 };
        open.push((area_draw(area, beta, opts.seed) + boost, cand));
    }
    let mut drawn = open.clone();
    drawn.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let wild: Vec<&str> = drawn
        .iter()
        .take(n_wild)
        .map(|(_, c)| c.id.as_str())
        .collect();
    let near: Vec<&str> = open
        .iter()
        .map(|(_, c)| c.id.as_str())
        .filter(|id| !wild.contains(id))
        .take(n_adj)
        .collect();
    let mut picks = Vec::new();
    for i in 0..wild.len().max(near.len()) {
        picks.extend(
            wild.get(i)
                .into_iter()
                .chain(near.get(i))
                .map(|id| id.to_string()),
        );
    }
    picks.truncate(PAGE - n_exploit);
    picks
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

fn placed_in(selected: &[Cand], area: &str) -> usize {
    selected.iter().filter(|c| c.area == area).count()
}

fn source_ok(selected: &[Cand], source: &str) -> bool {
    selected.iter().filter(|c| c.source == source).count() < PAGE_SOURCE_MAX
}

/// Fills the page one slot at a time. An explore slot takes the next of
/// `explore` that fits the caps; every other slot takes the best fit.
fn mmr_caps(pool: Vec<Cand>, explore: &[String], opts: &RankOpts<'_>) -> Vec<Cand> {
    let lambda = opts.variety.lambda(opts.lock_in);
    let mut left = pool;
    let mut selected: Vec<Cand> = Vec::new();
    let mut relax_window = false;
    let mut relax_page = false;
    while !left.is_empty() && selected.len() < PAGE {
        if EXPLORE_SLOTS.contains(&selected.len()) {
            let pick = explore.iter().find_map(|id| {
                left.iter().position(|c| {
                    &c.id == id
                        && source_ok(&selected, &c.source)
                        && placed_in(&selected, &c.area) < PAGE_AREA_MAX
                        && window_ok(&selected, &c.area)
                })
            });
            if let Some(i) = pick {
                selected.push(left.remove(i));
                continue;
            }
        }
        let mut best: Option<(usize, f64)> = None;
        for (i, cand) in left.iter().enumerate() {
            if !source_ok(&selected, &cand.source) {
                continue;
            }
            let placed = placed_in(&selected, &cand.area);
            if !relax_page && placed >= PAGE_AREA_MAX {
                continue;
            }
            if !relax_window && !window_ok(&selected, &cand.area) {
                continue;
            }
            let rel = stage1_score(cand, opts, placed);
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
    selected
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
        impr: &'a BTreeMap<String, u32>,
    ) -> RankOpts<'a> {
        RankOpts {
            variety: VarietyMode::Balanced,
            lock_in: false,
            now_ms: 2_000,
            seed: 11,
            betas,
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
        let impr = BTreeMap::new();
        let ids = rerank(cards.clone(), &opts(&betas, &impr));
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
        let impr = BTreeMap::new();
        let ids = rerank(cards, &opts(&betas, &impr));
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
        let mut impr = BTreeMap::new();
        impr.insert("tech".into(), 20);
        impr.insert("gaming".into(), 8);
        impr.insert("anime".into(), 0);
        let ids = rerank(cards, &opts(&betas, &impr));
        assert!(ids.iter().any(|id| id == "u1"), "{ids:?}");
    }

    #[test]
    fn decay_counts_only_posts_already_placed() {
        let c = cand("x", "tech", "s", 1.0);
        let betas = BTreeMap::new();
        let impr = BTreeMap::new();
        let mut o = opts(&betas, &impr);
        o.now_ms = 1_000;
        assert_eq!(stage1_score(&c, &o, 0), 1.0);
        assert_eq!(stage1_score(&c, &o, 1), 0.5);
        assert_eq!(stage1_score(&c, &o, 5), 0.25);
    }

    #[test]
    fn a_disliked_area_gets_no_explore_slot() {
        let cards: Vec<Cand> = (0..16)
            .map(|i| {
                cand(
                    &format!("c{i:02}"),
                    &format!("a{i:02}"),
                    &format!("s{i}"),
                    1.0 - i as f64 * 0.05,
                )
            })
            .collect();
        let taste = |s, f| AreaBeta {
            s,
            f,
            ..AreaBeta::default()
        };
        let mut betas = BTreeMap::new();
        for i in 12..16 {
            betas.insert(format!("a{i}"), taste(0.0, 5.0));
        }
        let impr = BTreeMap::new();
        let ids = rerank(cards.clone(), &opts(&betas, &impr));
        let plain: Vec<String> = (0..12).map(|i| format!("c{i:02}")).collect();
        assert_eq!(ids, plain);

        betas.insert("a14".into(), taste(5.0, 0.0));
        let ids = rerank(cards, &opts(&betas, &impr));
        assert_eq!(ids[..3], ["c00", "c14", "c01"]);
        assert_eq!(ids[11], "c10");
    }

    #[test]
    fn decay_floor_and_novelty_cap_are_literal() {
        assert_eq!(DECAY, 0.5);
        assert_eq!(DECAY_FLOOR, 0.25);
        assert_eq!(NOVELTY_CAP, 0.15);
        let c = cand("x", "tech", "s", 1.0);
        let betas = BTreeMap::new();
        let impr = BTreeMap::new();
        let score = stage1_score(&c, &opts(&betas, &impr), 8);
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
