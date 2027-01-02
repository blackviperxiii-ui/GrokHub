//! The only reasons a turn goes online by itself.

use std::cmp::Reverse;

use nyx_core::local_facts::routing::Level;
use nyx_core::local_skills::record::valid_speed;

use super::select::{held, holds, is_loaded, prefer};
use super::{Candidate, Outcomes, Turn, World};

/// Comparable turns needed before a model's record counts against it.
pub const MIN_TRIES: u32 = 10;
/// Longest uncached prefill worth waiting for.
pub const MAX_PREFILL_SECS: f64 = 60.0;
/// Slowest placement worth using while the hardware is busy.
pub const MIN_BUSY_TOK_S: f64 = 8.0;
/// Same-kind strikes, or corrections on one model, that exhaust it.
pub const STRIKES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    MissingCapability,
    BeyondLocal,
    LocalExhausted,
    ContextExceeded,
    LocalUnavailable,
    HardwareBusy,
}

impl Code {
    pub const ALL: [Code; 6] = [
        Code::MissingCapability,
        Code::BeyondLocal,
        Code::LocalExhausted,
        Code::ContextExceeded,
        Code::LocalUnavailable,
        Code::HardwareBusy,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Code::MissingCapability => "missing_capability",
            Code::BeyondLocal => "beyond_local",
            Code::LocalExhausted => "local_exhausted",
            Code::ContextExceeded => "context_exceeded",
            Code::LocalUnavailable => "local_unavailable",
            Code::HardwareBusy => "hardware_busy",
        }
    }
}

/// What went wrong on a local model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The engine failed to start or crashed.
    Engine,
    /// One strike left after the full repair sequence.
    Strike,
    /// The whole strike allowance is spent.
    StruckOut,
    /// The reply failed verification.
    Verify,
}

/// The models that can serve a turn.
pub(super) struct Pool<'a> {
    pub models: Vec<&'a Candidate>,
}

pub(super) fn launchable(c: &Candidate) -> bool {
    c.context > 0
}

fn fast_enough(c: &Candidate) -> bool {
    c.record.speed().is_none_or(|s| s >= MIN_BUSY_TOK_S)
}

/// Whether `c` reads the content it doesn't hold within the limit.
fn reads_in_time(c: &Candidate, turn: &Turn, world: &World) -> bool {
    let cached = if is_loaded(c, world) {
        turn.cached_tokens
    } else {
        0
    };
    let fresh = turn.content().saturating_sub(cached);
    valid_speed(c.record.measured.prefill_tok_s)
        .is_none_or(|s| fresh as f64 / s <= MAX_PREFILL_SECS)
}

fn failing(o: Outcomes) -> bool {
    o.tries >= MIN_TRIES && u64::from(o.passed) * 2 < u64::from(o.tries)
}

/// F2: extreme work far beyond every installed model, or heavy work the
/// best one usually fails. Other heavy work tries that model first.
pub(super) fn beyond(models: &[&Candidate], turn: &Turn, world: &World) -> bool {
    let p = &turn.profile;
    if p.level < Level::Heavy {
        return false;
    }
    let Some(top) = models
        .iter()
        .max_by_key(|c| (c.skill(p.domain), Reverse(c.id())))
    else {
        return false;
    };
    let short = world
        .thresholds
        .required(p.level)
        .saturating_sub(top.skill(p.domain));
    let far = p.level == Level::Extreme && short > world.thresholds.beyond_gap;
    far || top.outcomes.get(&p.domain).is_some_and(|o| failing(*o))
}

/// Narrow `models` to those that meet the turn's hard needs, or name the
/// reason none does.
pub(super) fn pool<'a>(world: &'a World, turn: &Turn) -> Result<Pool<'a>, Code> {
    let online = turn.may_go_online();
    let all: Vec<&Candidate> = world.candidates.iter().filter(|c| launchable(c)).collect();
    if all.is_empty() {
        return Err(Code::LocalUnavailable);
    }
    if turn.media && !world.media_helper {
        return Err(Code::MissingCapability);
    }
    let vision = turn.profile.needs.vision;
    let capable: Vec<&Candidate> = all.into_iter().filter(|c| c.window(vision) > 0).collect();
    if capable.is_empty() {
        return Err(Code::MissingCapability);
    }
    let capable = prefer(capable, |c| !held(c, turn));

    let mut now: Vec<&Candidate> = capable.iter().copied().filter(|c| c.fits).collect();
    if world.busy {
        if online {
            now.retain(|c| fast_enough(c));
        } else {
            now = prefer(now, fast_enough);
        }
        if now.is_empty() {
            return Err(Code::HardwareBusy);
        }
    } else if now.is_empty() {
        // No reason covers this; the server's own memory checks decide.
        now.clone_from(&capable);
    }

    let roomy: Vec<&Candidate> = now
        .iter()
        .copied()
        .filter(|c| holds(c, turn) && reads_in_time(c, turn, world))
        .collect();
    if !roomy.is_empty() {
        now = roomy;
    } else if online {
        return Err(Code::ContextExceeded);
    } else {
        let widest = now.iter().map(|c| c.window(vision)).max().unwrap_or(0);
        now.retain(|c| c.window(vision) == widest);
    }

    // Judged on everything installed, so a busy moment alone isn't F2.
    let judges = if world.busy || world.memory_pressure {
        &capable
    } else {
        &now
    };
    if online && beyond(judges, turn, world) {
        return Err(Code::BeyondLocal);
    }
    Ok(Pool { models: now })
}
