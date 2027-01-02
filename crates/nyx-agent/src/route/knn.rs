//! B5–B7: nearest-neighbour memory for the ask reader ([`super::ask`]).
//!
//! The rules read every typed turn. When the small on-device embedding model
//! ([`crate::memory_embed`]) is on disk, the turn's words are also embedded
//! (microseconds, no tokens) and compared with a bank of labeled turns: the
//! hand-labeled sets in [`super::ask_set`] plus turns whose outcome this
//! computer saw. The `k` closest neighbours vote on the lane and the effort:
//!
//! - too few close neighbours (`knn:thin`): the rules stand;
//! - a vote whose calibrated confidence is under [`TRUST`]: the rules stand,
//!   untouched;
//! - neighbours agreeing on one rung at [`AGREE`] or more win (`knn:agree`,
//!   `knn:raise`, `knn:lower`), and on the lane too when the rules weren't sure
//!   (`knn:lane`);
//! - otherwise the higher of the two efforts wins (`knn:raise` or
//!   `knn:mixed`): under-thinking costs more than over-thinking;
//! - a stakes turn (A3) is never lowered or moved off its lane: neighbours
//!   may only raise it (`knn:hold` when they'd have lowered it).
//!
//! No model on disk, `memory_embeddings` off, or an 18+ or banned turn: the
//! bank is never read and the read is the rules' alone. The bank on disk
//! (`models/ask_bank.json`) holds embeddings, kinds, lanes, rungs, outcomes
//! and times only, never a word of any turn, capped at [`BANK_CAP`].

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use nyx_core::adult_guard::{self, Risk};
use nyx_core::model_registry::store::{models_dir, read_json, write_json};
use nyx_core::model_registry::EFFORT_LADDER;
use nyx_core::static_embed::{cosine, StaticModel};
use serde::{Deserialize, Serialize};

use super::ask::{self, AskContext, AskKind, AskRead, Stakes, LOW, STAKES_LANE, XHIGH};
use super::ask_set::{HELD_OUT, SET, STAKES_HELD_OUT, STAKES_SET};

/// The bank of turns this computer learned, under `{config}/models/`.
pub const BANK_FILE: &str = "ask_bank.json";
pub const BANK_SCHEMA: u32 = 1;
/// Learned turns kept; the oldest goes first.
pub const BANK_CAP: usize = 2_000;
/// Neighbours that vote.
pub const K: usize = 50;
/// Cosine below this is no neighbour at all.
pub const SIM_FLOOR: f32 = 0.6;
/// Close neighbours needed before the bank says anything.
pub const MIN_CLOSE: usize = 5;
/// Weighted share of the vote that counts as strong agreement.
pub const AGREE: f64 = 0.7;
/// A rule read at least this sure keeps its lane whatever the neighbours say.
pub const LANE_TRUST: f64 = 0.35;
/// Chats with a turn waiting on its outcome.
const PENDING_CAP: usize = 256;
/// Pending turns file beside `ask_bank.json`.
pub const PENDING_FILE: &str = "ask_pending.json";
pub const PENDING_SCHEMA: u32 = 1;
/// 30-day half-life for neighbour vote weights.
const AGE_HALF_LIFE_MS: u64 = 30 * 86_400_000;
/// Drop bank entries whose age weight falls below this.
const AGE_WEIGHT_FLOOR: f64 = 0.01;
/// Timestamps below this are treated as unusable / pre-migration counters
/// (shipped seeds use 0; older fixtures used small ordinals). 2015-01-01 UTC.
const PLAUSIBLE_AT_MS: u64 = 1_420_070_400_000;

/// One labeled turn: where it went and how it ended. Never its words.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Unit-length embedding.
    pub v: Vec<f32>,
    pub kind: AskKind,
    pub lane: &'static str,
    /// Rung on [`EFFORT_LADDER`].
    pub effort: usize,
    /// It worked at `effort` (false: `effort` wasn't enough).
    pub ok: bool,
    /// Unix ms; 0 for the shipped labeled sets.
    pub at: u64,
}

impl Entry {
    /// The rung this entry says such a turn needs: the one that worked, or one
    /// above the one that didn't. Never past xhigh, as a read never starts there.
    pub fn vote(&self) -> usize {
        if self.ok {
            self.effort.min(XHIGH)
        } else {
            (self.effort + 1).min(XHIGH)
        }
    }
}

/// What the neighbours did to a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Thin,
    Agree,
    Raise,
    Lower,
    Hold,
    Mixed,
}

impl Verdict {
    pub fn id(self) -> &'static str {
        match self {
            Verdict::Thin => "knn:thin",
            Verdict::Agree => "knn:agree",
            Verdict::Raise => "knn:raise",
            Verdict::Lower => "knn:lower",
            Verdict::Hold => "knn:hold",
            Verdict::Mixed => "knn:mixed",
        }
    }
}

/// The rule id logged when the neighbours moved the lane.
pub const LANE_RULE: &str = "knn:lane";

fn rung(e: &str) -> usize {
    EFFORT_LADDER.iter().position(|r| *r == e).unwrap_or(0)
}

/// Stamp unusable timestamps to `now_ms` (legacy seeds and ordinal fixtures).
pub fn usable_at(at: u64, now_ms: u64) -> u64 {
    if at < PLAUSIBLE_AT_MS {
        now_ms
    } else {
        at
    }
}

/// Age weight `2^(-age / 30 days)`. Legacy / unusable `at` uses `now_ms` once
/// (migration time) so they start fading from first load after this change.
pub fn age_weight(at: u64, now_ms: u64) -> f64 {
    let at = usable_at(at, now_ms);
    let age = now_ms.saturating_sub(at);
    nyx_core::learn::sequence::decay_weight(1.0, age, AGE_HALF_LIFE_MS)
}

/// The `k` closest entries at or above [`SIM_FLOOR`], closest first.
/// Stakes-lane entries vote only on a stakes turn: their effort came from
/// words this turn doesn't have.
pub fn neighbours<'a>(
    v: &[f32],
    bank: impl IntoIterator<Item = &'a Entry>,
    stakes: bool,
) -> Vec<(f32, &'a Entry)> {
    neighbours_at(v, bank, stakes, 0)
}

/// [`neighbours`] with age-weighted vote mass at `now_ms` (0 = ignore age).
/// Similarity still gates membership at [`SIM_FLOOR`]; the returned score is
/// `sim * age_weight` so older neighbours vote less.
pub fn neighbours_at<'a>(
    v: &[f32],
    bank: impl IntoIterator<Item = &'a Entry>,
    stakes: bool,
    now_ms: u64,
) -> Vec<(f32, &'a Entry)> {
    let mut near: Vec<(f32, &Entry)> = bank
        .into_iter()
        .filter(|e| stakes || e.lane != STAKES_LANE)
        .filter(|e| now_ms == 0 || age_weight(e.at, now_ms) >= AGE_WEIGHT_FLOOR)
        .map(|e| {
            let sim = cosine(v, &e.v);
            let w = if now_ms == 0 {
                1.0
            } else {
                age_weight(e.at, now_ms)
            };
            (sim, (sim as f64 * w) as f32, e)
        })
        .filter(|(sim, _, _)| *sim >= SIM_FLOOR)
        .map(|(_, score, e)| (score, e))
        .collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    near.truncate(K);
    near
}

/// The heaviest key in `w` and its share of `total`; ties go to the larger key.
fn top<T: Ord + Copy>(w: &BTreeMap<T, f64>, total: f64) -> Option<(T, f64)> {
    w.iter()
        .max_by(|a, b| a.1.total_cmp(b.1).then(a.0.cmp(b.0)))
        .map(|(k, x)| (*k, if total > 0.0 { x / total } else { 0.0 }))
}

/// How sure the neighbours were about a turn, in thousandths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confidence {
    /// Weighted vote share of the top lane.
    pub raw: u16,
    /// The chance the top lane is right, from [`CALIBRATION`].
    pub calibrated: Option<u16>,
}

impl Confidence {
    pub fn share(thousandths: u16) -> f64 {
        f64::from(thousandths) / 1_000.0
    }
}

thread_local! {
    static CAPTURED: Cell<Option<Confidence>> = const { Cell::new(None) };
}

/// The confidence of each chat's newest turn, for its later calls.
static CAPTURED_TURNS: Mutex<BTreeMap<String, (u64, Option<Confidence>)>> =
    Mutex::new(BTreeMap::new());

/// What the last [`blend_at`] or [`blend_turn`] on this thread captured.
/// `None` when kNN didn't run or found no neighbour.
pub fn take_confidence() -> Option<Confidence> {
    CAPTURED.with(Cell::take)
}

fn lane_votes<'a>(near: &[(f32, &'a Entry)]) -> BTreeMap<&'a str, f64> {
    let mut lanes: BTreeMap<&str, f64> = BTreeMap::new();
    for (s, e) in near {
        *lanes.entry(e.lane).or_default() += *s as f64;
    }
    lanes
}

// ---------------------------------------------------------------- calibration

/// Calibrated confidence a vote needs before it may change the read.
pub const TRUST: f64 = 0.5;

/// The mapping used when there is nothing sound to fit on: the input itself
/// (vote share times mean cosine), which is never above the raw share.
pub const FALLBACK_CALIBRATION: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 1.0)];

/// `(input, calibrated)` points, rising in both, for the shipped embedding
/// model. Regenerate with
/// `GROKHUB_EMBED_DIR=<potion-base-8M folder> cargo test -p nyx-agent --lib knn_calibration_refit -- --nocapture`.
///
/// Fitted on [`SET`] alone by [`refit`].
pub const CALIBRATION: &[(f64, f64)] = &[
    (0.0588, 0.0),
    (0.0945, 0.0),
    (0.0947, 0.375),
    (0.1132, 0.375),
    (0.1133, 0.5915),
    (0.3207, 0.5915),
    (0.3451, 1.0),
    (0.4053, 1.0),
];

/// One labeled vote: the calibration input and whether the top lane was right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Vote share of the top lane.
    pub share: f64,
    /// `share` times the mean cosine of the voters.
    pub input: f64,
    pub hit: bool,
}

/// A fitted mapping, or the fallback and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub points: Vec<(f64, f64)>,
    pub fallback: Option<&'static str>,
}

fn unit_range(x: f64) -> bool {
    (0.0..=1.0).contains(&x)
}

/// Whether `points` is a usable mapping: in range, inputs rising, outputs
/// never falling.
pub fn valid_calibration(points: &[(f64, f64)]) -> bool {
    !points.is_empty()
        && points.iter().all(|(x, y)| unit_range(*x) && unit_range(*y))
        && points
            .windows(2)
            .all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1)
}

/// Isotonic regression by pool-adjacent-violators over `(input, hit)`. Each
/// pooled block becomes two points, at its lowest and highest input.
pub fn fit(samples: &[(f64, bool)]) -> Fit {
    let fallback = |why| Fit {
        points: FALLBACK_CALIBRATION.to_vec(),
        fallback: Some(why),
    };
    if samples.is_empty() {
        return fallback("no calibration samples");
    }
    if samples.iter().any(|(x, _)| !unit_range(*x)) {
        return fallback("a calibration input is outside 0 to 1");
    }
    if samples.iter().all(|(_, hit)| *hit == samples[0].1) {
        return fallback("every calibration sample has the same outcome");
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    // (lowest input, highest input, hits, count)
    let mut blocks: Vec<(f64, f64, f64, f64)> = Vec::new();
    for (x, hit) in sorted {
        let mut b = (x, x, f64::from(u8::from(hit)), 1.0);
        while let Some(&last) = blocks.last() {
            if last.1 < b.0 && last.2 / last.3 < b.2 / b.3 {
                break;
            }
            blocks.pop();
            b = (last.0, b.1, last.2 + b.2, last.3 + b.3);
        }
        blocks.push(b);
    }
    let mut points = Vec::new();
    for (lo, hi, hits, n) in blocks {
        points.push((lo, hits / n));
        if hi > lo {
            points.push((hi, hits / n));
        }
    }
    let round = |x: f64| (x * 10_000.0).round() / 10_000.0;
    let mut points: Vec<(f64, f64)> = points
        .into_iter()
        .map(|(x, y)| (round(x), round(y)))
        .collect();
    // Rounding can land two neighbouring blocks on one input; keep the higher.
    points.reverse();
    points.dedup_by(|a, b| a.0 == b.0);
    points.reverse();
    Fit {
        points,
        fallback: None,
    }
}

/// `input` through `points`, interpolated between them and flat past either
/// end. An unusable mapping reads as the fallback. `None` for a non-finite input.
pub fn calibrate(points: &[(f64, f64)], input: f64) -> Option<f64> {
    if !input.is_finite() {
        return None;
    }
    let points = if valid_calibration(points) {
        points
    } else {
        FALLBACK_CALIBRATION
    };
    let x = input.clamp(0.0, 1.0);
    let at = points.partition_point(|(p, _)| *p <= x);
    let y = match (at.checked_sub(1).map(|i| points[i]), points.get(at)) {
        (Some((x0, y0)), Some(&(x1, y1))) => y0 + (y1 - y0) * (x - x0) / (x1 - x0),
        (Some((_, y)), None) | (None, Some(&(_, y))) => y,
        (None, None) => x,
    };
    Some(y.clamp(0.0, 1.0))
}

/// Expected calibration error of `(confidence, hit)` over ten equal bins.
pub fn ece(rows: &[(f64, bool)]) -> f64 {
    let mut bins = [(0.0, 0.0); 10];
    for &(p, hit) in rows {
        let b = &mut bins[((p * 10.0) as usize).min(9)];
        b.0 += p;
        b.1 += f64::from(u8::from(hit));
    }
    if rows.is_empty() {
        return 0.0;
    }
    bins.iter().map(|(p, hits)| (p - hits).abs()).sum::<f64>() / rows.len() as f64
}

/// The top lane, its share and the calibration input of a vote.
fn vote<'a>(v: &[f32], near: &[(f32, &'a Entry)]) -> Option<(&'a str, f64, f64)> {
    let total: f64 = near.iter().map(|(s, _)| *s as f64).sum();
    let (lane, share) = top(&lane_votes(near), total)?;
    let mean = near
        .iter()
        .map(|(_, e)| cosine(v, &e.v) as f64)
        .sum::<f64>()
        / near.len() as f64;
    if !total.is_finite() || !share.is_finite() || !mean.is_finite() {
        return None;
    }
    let share = share.clamp(0.0, 1.0);
    Some((lane, share, (share * mean.clamp(0.0, 1.0)).clamp(0.0, 1.0)))
}

/// The vote each row of `rows` gets from its [`MIN_CLOSE`] closest entries in
/// `bank`, leaving out the row's own entry when `rows` is the bank.
///
/// The labeled rows are too sparse for [`SIM_FLOOR`]: on the shipped model six
/// of them have any neighbour above it and none has five. Offline scoring
/// therefore lets the closest [`MIN_CLOSE`] vote at any positive cosine, which
/// also covers the low inputs out-of-distribution turns produce.
pub fn samples(
    model: &StaticModel,
    rows: &[(&str, AskKind, &str, &str)],
    bank: &[(&str, AskKind, &str, &str)],
    leave_one_out: bool,
) -> Vec<Sample> {
    let entries: Vec<Option<Entry>> = bank.iter().map(|r| seed_entry(model, r, false)).collect();
    rows.iter()
        .enumerate()
        .filter_map(|(i, (text, kind, _, _))| {
            let v = model.encode(ask::own_words(text))?;
            let others = entries
                .iter()
                .enumerate()
                .filter(|(j, _)| !(leave_one_out && *j == i))
                .filter_map(|(_, e)| e.as_ref());
            let mut near: Vec<(f32, &Entry)> = others
                .map(|e| (cosine(&v, &e.v), e))
                .filter(|(s, _)| *s > 0.0)
                .collect();
            near.sort_by(|a, b| b.0.total_cmp(&a.0));
            near.truncate(MIN_CLOSE);
            let (lane, share, input) = vote(&v, &near)?;
            Some(Sample {
                share,
                input,
                hit: lane == kind.lane(),
            })
        })
        .collect()
}

/// Fit on `tuning` alone, each row against the others. Offline only.
pub fn fit_on(model: &StaticModel, tuning: &[(&str, AskKind, &str, &str)]) -> Fit {
    let rows: Vec<(f64, bool)> = samples(model, tuning, tuning, true)
        .into_iter()
        .map(|s| (s.input, s.hit))
        .collect();
    fit(&rows)
}

/// The fit [`CALIBRATION`] comes from: [`SET`] and nothing else.
pub fn refit(model: &StaticModel) -> Fit {
    fit_on(model, SET)
}

fn thousandths(x: f64) -> u16 {
    (x.clamp(0.0, 1.0) * 1_000.0).round() as u16
}

/// The rule read blended with its neighbours in `bank` (`v` is the turn's
/// embedding). Pure. Pass `now_ms` via [`blend_at`] so neighbour votes decay.
pub fn blend<'a>(
    read: AskRead,
    v: &[f32],
    bank: impl IntoIterator<Item = &'a Entry>,
    cx: &AskContext<'_>,
) -> AskRead {
    blend_at(read, v, bank, cx, 0)
}

/// [`blend`] with an explicit clock for age-weighted neighbour votes.
pub fn blend_at<'a>(
    read: AskRead,
    v: &[f32],
    bank: impl IntoIterator<Item = &'a Entry>,
    cx: &AskContext<'_>,
    now_ms: u64,
) -> AskRead {
    blend_with(CALIBRATION, read, v, bank, cx, now_ms)
}

/// [`blend_at`] with the vote judged through `points`.
pub(crate) fn blend_with<'a>(
    points: &[(f64, f64)],
    mut read: AskRead,
    v: &[f32],
    bank: impl IntoIterator<Item = &'a Entry>,
    cx: &AskContext<'_>,
    now_ms: u64,
) -> AskRead {
    CAPTURED.with(|c| c.set(None));
    if !v.iter().all(|x| x.is_finite()) {
        return read;
    }
    let stakes = read.stakes != Stakes::None;
    let near = neighbours_at(v, bank, stakes, now_ms);
    let voted =
        vote(v, &near).and_then(|(_, share, input)| Some((share, calibrate(points, input)?)));
    CAPTURED.with(|c| {
        c.set(voted.map(|(share, cal)| Confidence {
            raw: thousandths(share),
            calibrated: Some(thousandths(cal)),
        }))
    });
    if near.len() < MIN_CLOSE {
        read.rules.push(Verdict::Thin.id().into());
        return read;
    }
    if voted.is_none_or(|(_, cal)| cal < TRUST) {
        return read;
    }
    let total: f64 = near.iter().map(|(s, _)| *s as f64).sum();
    let mut lane_moved = false;
    if !stakes && read.confidence < LANE_TRUST {
        let lanes = lane_votes(&near);
        if let Some((lane, share)) = top(&lanes, total)
            && share >= AGREE
            && lane != read.lane()
        {
            let mut kinds: BTreeMap<AskKind, f64> = BTreeMap::new();
            for (s, e) in near.iter().filter(|(_, e)| e.lane == lane) {
                *kinds.entry(e.kind).or_default() += *s as f64;
            }
            if let Some((kind, _)) = top(&kinds, total) {
                read.kind = kind;
                lane_moved = true;
            }
        }
    }
    let mut votes: BTreeMap<usize, f64> = BTreeMap::new();
    for (s, e) in &near {
        *votes.entry(e.vote()).or_default() += *s as f64;
    }
    let r = read.effort;
    // A stakes turn keeps its rung as a floor; a picture is never no-thinking.
    let floor = if stakes {
        r
    } else if cx.needs_image {
        LOW
    } else {
        0
    };
    let strong = top(&votes, total).filter(|(_, share)| *share >= AGREE);
    let (verdict, e) = match strong {
        Some((n, _)) if n > r => (Verdict::Raise, n),
        Some((n, _)) if n < r && stakes => (Verdict::Hold, r),
        Some((n, _)) if n.max(floor) < r => (Verdict::Lower, n.max(floor)),
        Some(_) => (Verdict::Agree, r),
        None => {
            // The weighted median: the lowest rung with half the vote at or below it.
            let mut seen = 0.0;
            let median = votes
                .iter()
                .find(|(_, w)| {
                    seen += **w;
                    seen >= total / 2.0
                })
                .map_or(r, |(n, _)| *n);
            if median > r {
                (Verdict::Raise, median)
            } else {
                (Verdict::Mixed, r)
            }
        }
    };
    read.effort = e;
    if let Some(first) = read.rules.first_mut() {
        *first = format!("ask:{}", read.kind.id());
    }
    if let Some(at) = read.rules.iter().position(|x| x.starts_with("ask:effort:")) {
        read.rules[at] = format!("ask:effort:{}", read.effort_name());
    }
    read.rules.push(verdict.id().into());
    if lane_moved {
        read.rules.push(LANE_RULE.into());
    }
    read
}

// ---------------------------------------------------------------- the seed

/// One shipped labeled row as an entry: the rung the rules pick, kept inside
/// the row's labeled range.
pub fn seed_entry(
    model: &StaticModel,
    row: &(&str, AskKind, &str, &str),
    stakes_row: bool,
) -> Option<Entry> {
    let (text, kind, lo, hi) = *row;
    let v = model.encode(ask::own_words(text))?;
    let effort = ask::read(text, &AskContext::default())
        .effort
        .clamp(rung(lo), rung(hi));
    Some(Entry {
        v,
        kind,
        lane: if stakes_row { STAKES_LANE } else { kind.lane() },
        effort,
        ok: true,
        at: 0,
    })
}

/// Every shipped labeled row (both sets, stakes included), embedded by `model`.
pub fn seed(model: &StaticModel) -> Vec<Entry> {
    let plain = SET.iter().chain(HELD_OUT).map(|r| (r, false));
    let stakes = STAKES_SET.iter().chain(STAKES_HELD_OUT).map(|r| (r, true));
    plain
        .chain(stakes)
        .filter_map(|(r, s)| seed_entry(model, r, s))
        .collect()
}

/// The seed for the model in use, embedded once per model.
static SEED: Mutex<Option<(usize, Arc<Vec<Entry>>)>> = Mutex::new(None);

fn seed_for(model: &Arc<StaticModel>) -> Arc<Vec<Entry>> {
    let id = Arc::as_ptr(model) as usize ^ model.dim();
    let mut slot = SEED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, seed)) = slot.as_ref()
        && *at == id
    {
        return seed.clone();
    }
    let s = Arc::new(seed(model));
    *slot = Some((id, s.clone()));
    s
}

// ---------------------------------------------------------------- the bank on disk

#[derive(Debug, Default, Serialize, Deserialize)]
struct BankFile {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    dim: usize,
    #[serde(default)]
    entries: Vec<DiskEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskEntry {
    /// The embedding as signed bytes (×127), base64.
    v: String,
    kind: String,
    lane: String,
    effort: String,
    ok: bool,
    at: u64,
}

pub fn bank_path(config_dir: &Path) -> PathBuf {
    models_dir(config_dir).join(BANK_FILE)
}

fn quantize(v: &[f32]) -> String {
    let bytes: Vec<u8> = v
        .iter()
        .map(|x| (x * 127.0).round().clamp(-127.0, 127.0) as i8 as u8)
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn dequantize(s: &str, dim: usize) -> Option<Vec<f32>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    if bytes.len() != dim {
        return None;
    }
    let mut v: Vec<f32> = bytes.iter().map(|b| *b as i8 as f32 / 127.0).collect();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    v.iter_mut().for_each(|x| *x /= norm);
    Some(v)
}

fn lane_of(s: &str) -> Option<&'static str> {
    AskKind::ALL
        .iter()
        .map(|k| k.lane())
        .chain([STAKES_LANE])
        .find(|l| *l == s)
}

impl DiskEntry {
    fn of(e: &Entry) -> Self {
        Self {
            v: quantize(&e.v),
            kind: e.kind.id().into(),
            lane: e.lane.into(),
            effort: EFFORT_LADDER[e.effort.min(EFFORT_LADDER.len() - 1)].into(),
            ok: e.ok,
            at: e.at,
        }
    }

    fn entry(&self, dim: usize) -> Option<Entry> {
        Some(Entry {
            v: dequantize(&self.v, dim)?,
            kind: AskKind::parse(&self.kind)?,
            lane: lane_of(&self.lane)?,
            effort: EFFORT_LADDER.iter().position(|r| *r == self.effort)?,
            ok: self.ok,
            at: self.at,
        })
    }
}

/// The learned turns, oldest first. A file for another model width loads empty.
/// Entries whose age weight is below the floor are pruned; legacy `at == 0`
/// rows receive the load time once so they start fading.
pub fn load_bank(config_dir: &Path, dim: usize) -> VecDeque<Entry> {
    let file: BankFile = read_json(&bank_path(config_dir)).unwrap_or_default();
    if file.dim != dim {
        return VecDeque::new();
    }
    let now_ms = nyx_core::now_ms();
    let mut out: VecDeque<Entry> = file
        .entries
        .iter()
        .filter_map(|e| e.entry(dim))
        .map(|mut e| {
            e.at = usable_at(e.at, now_ms);
            e
        })
        .filter(|e| age_weight(e.at, now_ms) >= AGE_WEIGHT_FLOOR)
        .collect();
    while out.len() > BANK_CAP {
        out.pop_front();
    }
    out
}

/// Write the learned turns (tmp file, then rename). Prunes faded entries.
pub fn save_bank(config_dir: &Path, dim: usize, entries: &VecDeque<Entry>) -> Result<(), String> {
    let now_ms = nyx_core::now_ms();
    let kept: Vec<DiskEntry> = entries
        .iter()
        .filter(|e| age_weight(e.at, now_ms) >= AGE_WEIGHT_FLOOR)
        .map(|e| {
            let mut d = DiskEntry::of(e);
            d.at = usable_at(d.at, now_ms);
            d
        })
        .collect();
    let file = BankFile {
        schema: BANK_SCHEMA,
        dim,
        entries: kept,
    };
    write_json(&bank_path(config_dir), &file)
}

/// The learned bank in memory, keyed by the config folder and model width.
static GROWN: Mutex<Option<(PathBuf, usize, VecDeque<Entry>)>> = Mutex::new(None);

fn with_grown<T>(config_dir: &Path, dim: usize, f: impl FnOnce(&mut VecDeque<Entry>) -> T) -> T {
    let mut slot = GROWN.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = !matches!(slot.as_ref(), Some((d, w, _)) if d == config_dir && *w == dim);
    if fresh {
        *slot = Some((config_dir.to_path_buf(), dim, load_bank(config_dir, dim)));
    }
    let (_, _, bank) = slot.as_mut().expect("loaded above");
    f(bank)
}

/// Add one learned turn, evicting the oldest past [`BANK_CAP`], and save.
pub fn record(config_dir: &Path, entry: Entry) {
    let dim = entry.v.len();
    with_grown(config_dir, dim, |bank| {
        bank.push_back(entry);
        while bank.len() > BANK_CAP {
            bank.pop_front();
        }
        let _ = save_bank(config_dir, dim, bank);
    });
}

// ---------------------------------------------------------------- live turns

/// A chat's turn waiting on its outcome: its embedding and what it ran at.
#[derive(Debug, Clone)]
struct Pending {
    turn: u64,
    v: Vec<f32>,
    read: AskRead,
    /// The rung of the turn's first routed call, its highest, and its latest.
    start: Option<usize>,
    peak: usize,
    last: usize,
    ok: bool,
    cancelled: bool,
    /// C10: a step of the turn hit trouble (a tool error, a failed check, a
    /// loop, a reject, an answer cut off by its budget).
    trouble: bool,
    /// When this pending entry was created (for eviction / persistence).
    at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingDisk {
    schema: u32,
    entries: Vec<PendingDiskEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingDiskEntry {
    key: String,
    turn: u64,
    v: String,
    kind: String,
    lane: String,
    stakes: String,
    d: f64,
    effort: usize,
    confidence: f64,
    start: Option<usize>,
    peak: usize,
    last: usize,
    ok: bool,
    cancelled: bool,
    trouble: bool,
    at: u64,
}

fn pending_path(config_dir: &Path) -> PathBuf {
    models_dir(config_dir).join(PENDING_FILE)
}

fn encode_v(v: &[f32]) -> String {
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode_v(s: &str, dim_hint: usize) -> Option<Vec<f32>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        out.push(f32::from_le_bytes(*chunk));
    }
    if dim_hint > 0 && out.len() != dim_hint {
        return None;
    }
    Some(out)
}

fn persist_pending(config_dir: &Path, map: &BTreeMap<String, Pending>) {
    let entries: Vec<PendingDiskEntry> = map
        .iter()
        .map(|(key, p)| PendingDiskEntry {
            key: key.clone(),
            turn: p.turn,
            v: encode_v(&p.v),
            kind: p.read.kind.id().into(),
            lane: p.read.lane().into(),
            stakes: p.read.stakes.id().unwrap_or("none").into(),
            d: p.read.d,
            effort: p.read.effort,
            confidence: p.read.confidence,
            start: p.start,
            peak: p.peak,
            last: p.last,
            ok: p.ok,
            cancelled: p.cancelled,
            trouble: p.trouble,
            at: p.at,
        })
        .collect();
    let file = PendingDisk {
        schema: PENDING_SCHEMA,
        entries,
    };
    let _ = write_json(&pending_path(config_dir), &file);
}

/// Restore pending turns after restart (idempotent settle still applies).
pub fn restore_pending(config_dir: &Path) {
    let file: PendingDisk = read_json(&pending_path(config_dir)).unwrap_or(PendingDisk {
        schema: PENDING_SCHEMA,
        entries: Vec::new(),
    });
    if file.schema != PENDING_SCHEMA {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    pending.clear();
    for e in file.entries {
        let Some(v) = decode_v(&e.v, 0) else {
            continue;
        };
        let Some(kind) = AskKind::parse(&e.kind) else {
            continue;
        };
        let stakes = match e.stakes.as_str() {
            "destructive" => Stakes::Destructive,
            "security" => Stakes::Security,
            _ => Stakes::None,
        };
        pending.insert(
            e.key,
            Pending {
                turn: e.turn,
                v,
                read: AskRead {
                    kind,
                    stakes,
                    d: e.d,
                    effort: e.effort,
                    confidence: e.confidence,
                    rules: vec![format!("ask:{}", kind.id())],
                    structural: false,
                    keyword_only: false,
                },
                start: e.start,
                peak: e.peak,
                last: e.last,
                ok: e.ok,
                cancelled: e.cancelled,
                trouble: e.trouble,
                at: e.at,
            },
        );
    }
}

fn evict_oldest_pending(
    map: &mut BTreeMap<String, Pending>,
    new_key: &str,
    config_dir: &Path,
    now_ms: u64,
) {
    if map.len() < PENDING_CAP || map.contains_key(new_key) {
        return;
    }
    let Some(oldest_key) = map.iter().min_by_key(|(_, p)| p.at).map(|(k, _)| k.clone()) else {
        return;
    };
    if let Some(old) = map.remove(&oldest_key) {
        // Settle if an observed outcome exists; otherwise mark censored.
        let entry = settled(&old, false, now_ms);
        if nyx_core::learn::events::started() {
            let ep_hash = nyx_core::learn::events::hash_subject("ep", &oldest_key);
            let did = format!("knn:{ep_hash}:{}", old.turn);
            let (outcome, outcome_kind, settled_at_ms) = match &entry {
                Some(e) => (
                    Some(if e.ok { 1.0 } else { 0.0 }),
                    nyx_core::learn::events::OutcomeKind::Implicit,
                    Some(now_ms),
                ),
                None => (None, nyx_core::learn::events::OutcomeKind::Censored, None),
            };
            nyx_core::learn::events::settle_decision(nyx_core::learn::events::DecisionSettlement {
                decision_id: did,
                settled_at_ms,
                outcome,
                outcome_kind,
                component: nyx_core::learn::events::AttributionComponent::Knn,
                supersedes: false,
                recording_gen: nyx_core::learn::hub::recording_generation().unwrap_or(0),
            });
        }
        if let Some(entry) = entry {
            record(config_dir, entry);
        }
    }
}

static PENDING: Mutex<BTreeMap<String, Pending>> = Mutex::new(BTreeMap::new());

/// What a finished turn teaches: the start rung when it worked without
/// climbing, the rung that finally worked when it climbed, or the rung that
/// wasn't enough when the next turn said it was wrong ("that's wrong", "try
/// again") or the turn hit trouble without climbing. A turn whose last call
/// errored or was cancelled teaches nothing: an outage says nothing about effort.
fn settled(p: &Pending, redo: bool, now_ms: u64) -> Option<Entry> {
    let start = p.start?;
    if p.cancelled || !p.ok {
        return None;
    }
    let ok = !redo && !(p.trouble && p.peak <= start);
    Some(Entry {
        v: p.v.clone(),
        kind: p.read.kind,
        lane: p.read.lane(),
        effort: if ok && p.last <= start { start } else { p.last },
        ok,
        at: now_ms,
    })
}

/// The read for one typed chat turn: the rules' `read` blended with the bank.
/// A new turn in `key` settles the one before it. Later calls in the same
/// turn reuse the first call's blend.
pub fn blend_turn(
    config_dir: &Path,
    key: &str,
    text: &str,
    turn: u64,
    cx: &AskContext<'_>,
    read: AskRead,
    now_ms: u64,
) -> AskRead {
    CAPTURED.with(|c| c.set(None));
    let Some(model) = crate::memory_embed::embedder() else {
        return read;
    };
    let words = ask::own_words(text);
    if !key.is_empty() {
        let prev = {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            match pending.get(key) {
                Some(p) if p.turn == turn => {
                    let kept = CAPTURED_TURNS.lock().unwrap_or_else(|e| e.into_inner());
                    let same = kept.get(key).filter(|(t, _)| *t == turn);
                    CAPTURED.with(|c| c.set(same.and_then(|(_, conf)| *conf)));
                    return p.read.clone();
                }
                Some(_) => pending.remove(key),
                None => None,
            }
        };
        let redo = nyx_core::outcome::is_correction(text) || ask::asks_redo(text);
        if let Some(prev_p) = prev {
            let entry = settled(&prev_p, redo, now_ms);
            if nyx_core::learn::events::started() {
                let ep_hash = nyx_core::learn::events::hash_subject("ep", key);
                let did = format!("knn:{ep_hash}:{}", prev_p.turn);
                let (outcome, outcome_kind, settled_at_ms) = match &entry {
                    Some(e) => (
                        Some(if e.ok { 1.0 } else { 0.0 }),
                        nyx_core::learn::events::OutcomeKind::Implicit,
                        Some(now_ms),
                    ),
                    None => (None, nyx_core::learn::events::OutcomeKind::Censored, None),
                };
                nyx_core::learn::events::settle_decision(
                    nyx_core::learn::events::DecisionSettlement {
                        decision_id: did,
                        settled_at_ms,
                        outcome,
                        outcome_kind,
                        component: nyx_core::learn::events::AttributionComponent::Knn,
                        supersedes: false,
                        recording_gen: nyx_core::learn::hub::recording_generation().unwrap_or(0),
                    },
                );
            }
            if let Some(entry) = entry {
                record(config_dir, entry);
            }
        }
    }
    // 18+ and banned turns never touch the bank.
    if adult_guard::check(words) != Risk::Clean {
        return read;
    }
    let Some(v) = model.encode(words) else {
        return read;
    };
    let seed = seed_for(&model);
    let read = with_grown(config_dir, v.len(), |grown| {
        blend_at(read, &v, seed.iter().chain(grown.iter()), cx, now_ms)
    });
    if !key.is_empty() {
        let mut kept = CAPTURED_TURNS.lock().unwrap_or_else(|e| e.into_inner());
        if kept.len() >= PENDING_CAP && !kept.contains_key(key) {
            kept.clear();
        }
        kept.insert(key.to_string(), (turn, CAPTURED.with(Cell::get)));
        drop(kept);
        if nyx_core::learn::events::started() {
            let ep_hash = nyx_core::learn::events::hash_subject("ep", key);
            let did = format!("knn:{ep_hash}:{turn}");
            let ctx_hash = nyx_core::learn::hub::context().context_hash();
            let rec_gen = nyx_core::learn::hub::recording_generation().unwrap_or(0);
            let stakes = read.stakes != Stakes::None;
            let action = read.lane().to_string();
            let rec = nyx_core::learn::events::DecisionRecord::new(
                did.clone(),
                now_ms,
                "route_knn",
                BANK_SCHEMA,
                action.clone(),
                vec![action.clone()],
                None,
                false,
                ctx_hash,
                nyx_core::learn::events::CONTEXT_SCHEMA_VERSION,
                format!(r#"{{"stakes":{stakes}}}"#),
                vec![nyx_core::learn::events::ShadowPick {
                    learner: "route_knn".into(),
                    action,
                    p: 0.0,
                }],
                nyx_core::learn::events::EligibilityFlags {
                    guard: stakes,
                    holdout: false,
                    privacy_stage: 0,
                },
                rec_gen,
                true,
                None,
            );
            nyx_core::learn::events::record_decision(rec);
            nyx_core::learn::events::put_pending_decision(
                nyx_core::learn::events::PendingDecision {
                    decision_id: did,
                    learner: "route_knn".into(),
                    scope_key: ep_hash,
                    created_at_ms: now_ms,
                    expires_at_ms: None,
                    shown_or_delivered: true,
                    recording_gen: rec_gen,
                    payload_json: format!(r#"{{"turn":{turn}}}"#),
                },
            );
        }
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        evict_oldest_pending(&mut pending, key, config_dir, now_ms);
        pending.insert(
            key.to_string(),
            Pending {
                turn,
                v,
                read: read.clone(),
                start: None,
                peak: 0,
                last: 0,
                ok: false,
                cancelled: false,
                trouble: false,
                at: now_ms,
            },
        );
        persist_pending(config_dir, &pending);
    }
    read
}

/// The rung the ladder picked for a call of `key`'s turn `turn`.
pub fn note_rung(key: &str, turn: u64, rung: usize) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = pending.get_mut(key).filter(|p| p.turn == turn) {
        p.start.get_or_insert(rung);
        p.peak = p.peak.max(rung);
        p.last = rung;
    }
}

/// C9: the learner moved the turn's first call to `rung`, so that is the
/// rung the turn started at.
pub fn note_start(key: &str, turn: u64, rung: usize) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = pending.get_mut(key).filter(|p| p.turn == turn) {
        p.start = Some(rung);
        p.peak = p.peak.max(rung);
        p.last = rung;
    }
}

/// C10: a step of `key`'s waiting turn `turn` hit trouble.
pub fn note_trouble(key: &str, turn: u64) {
    if let Some(p) = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(key)
        .filter(|p| p.turn == turn)
    {
        p.trouble = true;
    }
}

/// How the latest call of `key`'s turn `turn` ended.
pub fn note_done(key: &str, turn: u64, ok: bool, cancelled: bool) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = pending.get_mut(key).filter(|p| p.turn == turn) {
        p.ok = ok;
        p.cancelled |= cancelled;
    }
}

#[cfg(test)]
pub(crate) fn pending_turn(key: &str) -> Option<u64> {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .map(|p| p.turn)
}

/// Drop exactly the example that was reclassified as sensitive.
pub(crate) fn forget_turn(key: &str, turn: u64) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.get(key).is_some_and(|p| p.turn == turn) {
        pending.remove(key);
    }
}

/// Drop `key`'s waiting turn (a holdout turn runs at a fixed rung and teaches nothing).
pub fn forget(key: &str) {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

/// Clear all kNN learned bank entries, pending turns, and in-memory caches.
pub fn forget_all(config_dir: &Path) -> Result<(), String> {
    if let Ok(mut pending) = PENDING.lock() {
        pending.clear();
    }
    if let Ok(mut grown) = GROWN.lock() {
        *grown = None;
    }
    for path in [bank_path(config_dir), pending_path(config_dir)] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}
