//! Which local model a turn gets when nothing holds it to another.

use std::cmp::Ordering;

use nyx_core::local_facts::routing::{Level, Thresholds};
use nyx_core::local_facts::ToolStanding;
use nyx_core::local_skills::record::valid_speed;

use super::{Candidate, Turn, Why, World};
use crate::route::local_fit::CEILING_FILL_PCT;

/// A cheaper model closer than this to the strongest isn't worth a stop.
pub const CLIMB_GAP: u8 = 10;
/// Decode speed assumed when a model has neither a measure nor an estimate.
const UNKNOWN_TOK_S: f64 = 20.0;
/// Prefill speed assumed, as a multiple of decode speed.
const PREFILL_RATIO: f64 = 10.0;

/// A chosen model and why.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick<'a> {
    pub model: &'a Candidate,
    pub why: Why,
}

/// Whether the turn asks for the strongest model whatever it costs.
pub(super) fn wants_strongest(turn: &Turn) -> bool {
    turn.profile.strongest || turn.profile.risk.is_some()
}

pub(super) fn qualifies(c: &Candidate, turn: &Turn, t: &Thresholds) -> bool {
    let p = &turn.profile;
    c.record.qualifies(p.domain, p.level, p.needs.tools, t)
}

pub(super) fn holds(c: &Candidate, turn: &Turn) -> bool {
    let window = c.window(turn.profile.needs.vision);
    window > 0 && turn.content().saturating_mul(100) <= window.saturating_mul(CEILING_FILL_PCT)
}

pub(super) fn held(c: &Candidate, turn: &Turn) -> bool {
    turn.profile.needs.tools && c.record.tool_standing == ToolStanding::Held
}

pub(super) fn is_loaded(c: &Candidate, world: &World) -> bool {
    world.loaded.as_deref() == Some(c.id())
}

/// `keep` applied to `pool`, unless that would empty it.
pub(super) fn prefer<'a>(
    pool: Vec<&'a Candidate>,
    keep: impl Fn(&Candidate) -> bool,
) -> Vec<&'a Candidate> {
    if pool.iter().any(|c| keep(c)) {
        pool.into_iter().filter(|c| keep(c)).collect()
    } else {
        pool
    }
}

fn decode(c: &Candidate) -> f64 {
    c.record.speed().unwrap_or(UNKNOWN_TOK_S)
}

/// Tokens a typical reply at `level` takes.
pub fn reply_tokens(level: Level) -> u64 {
    match level {
        Level::Light => 150,
        Level::Standard => 400,
        Level::Heavy => 1_200,
        Level::Extreme => 2_000,
    }
}

/// Milliseconds `turn` is expected to take on `c`: load, prefill and decode.
pub fn expected_ms(c: &Candidate, turn: &Turn, world: &World) -> u64 {
    let warm = is_loaded(c, world);
    let window = c.window(turn.profile.needs.vision);
    let prompt = turn.prompt_tokens.max(turn.content()).min(window);
    let (load, fresh) = if warm {
        (0, prompt.saturating_sub(turn.cached_tokens))
    } else {
        (c.load_cost(), prompt)
    };
    let out = decode(c);
    let prefill = valid_speed(c.record.measured.prefill_tok_s).unwrap_or(out * PREFILL_RATIO);
    let secs = fresh as f64 / prefill + reply_tokens(turn.profile.level) as f64 / out;
    load.saturating_add((secs * 1_000.0) as u64)
}

/// Measured speeds when both have one, else estimates.
fn faster(a: &Candidate, b: &Candidate) -> bool {
    let (a, b) = (&a.record, &b.record);
    let pair = match (
        valid_speed(a.measured.decode_tok_s),
        valid_speed(b.measured.decode_tok_s),
    ) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => valid_speed(a.expected_tok_s).zip(valid_speed(b.expected_tok_s)),
    };
    pair.is_some_and(|(x, y)| x.total_cmp(&y) == Ordering::Greater)
}

/// The strongest of `pool` in the turn's domain. The faster wins a tie.
pub(super) fn strongest<'a>(
    pool: &[&'a Candidate],
    turn: &Turn,
    t: &Thresholds,
) -> Option<&'a Candidate> {
    let d = turn.profile.domain;
    let top = pool.iter().map(|c| c.skill(d)).max()?;
    let mut tied: Vec<&Candidate> = pool
        .iter()
        .copied()
        .filter(|c| t.tied(top, c.skill(d)))
        .collect();
    tied.sort_by(|a, b| b.skill(d).cmp(&a.skill(d)).then(a.id().cmp(b.id())));
    let mut best = *tied.first()?;
    for c in &tied[1..] {
        if faster(c, best) {
            best = c;
        }
    }
    Some(best)
}

/// The strongest model to fall back on: on a tool turn, one whose calls
/// can be relied on when there is one.
pub(super) fn best<'a>(
    pool: &[&'a Candidate],
    turn: &Turn,
    t: &Thresholds,
) -> Option<&'a Candidate> {
    let pool = prefer(pool.to_vec(), |c| {
        !turn.profile.needs.tools || c.record.calls_tools(t)
    });
    strongest(&pool, turn, t)
}

/// The model for `turn` among `pool`, which already meets its hard needs.
/// `resident` is kept when it qualifies.
pub fn choose<'a>(
    pool: &[&'a Candidate],
    resident: Option<&str>,
    turn: &Turn,
    world: &World,
) -> Option<Pick<'a>> {
    let t = &world.thresholds;
    let p = &turn.profile;
    let pick = |model, why| Some(Pick { model, why });
    let able: Vec<&Candidate> = pool
        .iter()
        .copied()
        .filter(|c| qualifies(c, turn, t))
        .collect();
    if wants_strongest(turn) {
        let model = strongest(&able, turn, t).or_else(|| best(pool, turn, t))?;
        return pick(model, Why::Strongest);
    }
    if let Some(c) = able.iter().find(|c| Some(c.id()) == resident) {
        return pick(c, Why::Resident);
    }
    let roomy = prefer(able, |c| c.window(p.needs.vision) >= p.needs.min_context);
    let Some(top) = strongest(&roomy, turn, t) else {
        return pick(best(pool, turn, t)?, Why::BestAvailable);
    };
    if p.level >= Level::Heavy {
        return pick(top, Why::Strongest);
    }
    let cheap = roomy
        .iter()
        .copied()
        .min_by_key(|c| (expected_ms(c, turn, world), c.id()))?;
    // Light turns rarely fail, so a close call there keeps the cheaper model.
    let gap = top.skill(p.domain).saturating_sub(cheap.skill(p.domain));
    if p.level > Level::Light && cheap.id() != top.id() && gap < CLIMB_GAP {
        return pick(top, Why::Strongest);
    }
    pick(cheap, Why::Cheapest)
}
