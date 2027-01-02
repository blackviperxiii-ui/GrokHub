//! Holding a conversation on its model, and the moves that are allowed.

use nyx_core::local_facts::routing::{Domain, Level};

use super::fallback::{self, Code, Failure, Pool, STRIKES};
use super::select::{self, best, choose, is_loaded, qualifies, wants_strongest, Pick};
use super::{Candidate, Choice, Decision, Scope, Target, Turn, Why, World};
use crate::route::local_effort::effort_for;
use crate::route::task_profile::{harder, Relation, TaskProfile, SURE};

/// Points the resident model must miss by before a new task moves up,
/// unless heavy work has a qualifying model to move to.
pub const UPGRADE_GAP: u8 = 5;
/// Idle time after which a conversation chooses afresh.
pub const IDLE_MS: u64 = 15 * 60 * 1_000;
/// Swap time every conversation may spend.
pub const BUDGET_FLOOR_MS: u64 = 3_000;
/// Share of active time, in percent, a conversation may spend swapping.
pub const BUDGET_PCT: u64 = 20;
/// Local models one task may use.
pub const MAX_MODELS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swap {
    /// A better fit the budget may refuse.
    Discretionary,
    /// Failure, a hard need, heavy work, pressure or the person's choice.
    Required,
}

/// One load the server finished or gave up on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// Unique per load, so a repeated report counts once.
    pub id: u64,
    /// The model loaded before; `None` for a cold start.
    pub from: Option<String>,
    pub to: String,
    pub kind: Swap,
    pub ms: u64,
    pub ok: bool,
}

/// Time one conversation has spent swapping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapBudget {
    pub swap_ms: u64,
    pub swaps: u32,
    pub discretionary: u32,
    pub active_ms: u64,
    last_load: Option<u64>,
}

impl SwapBudget {
    pub fn limit_ms(&self) -> u64 {
        (self.active_ms.saturating_mul(BUDGET_PCT) / 100).max(BUDGET_FLOOR_MS)
    }

    /// Whether a discretionary swap expected to take `estimate` may happen.
    /// The first is free. An unknown estimate reads as the average so far.
    pub fn allows(&self, estimate: u64) -> bool {
        if self.swaps == 0 {
            return true;
        }
        let next = match estimate {
            0 => self.swap_ms / u64::from(self.swaps),
            n => n,
        };
        self.swap_ms.saturating_add(next) <= self.limit_ms()
    }

    fn record(&mut self, load: &Load) {
        let swapped = load.from.as_ref().is_some_and(|f| *f != load.to);
        if !load.ok || !swapped || self.last_load == Some(load.id) {
            return;
        }
        self.last_load = Some(load.id);
        self.swap_ms = self.swap_ms.saturating_add(load.ms);
        self.swaps += 1;
        if load.kind == Swap::Discretionary {
            self.discretionary += 1;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Task {
    tried: Vec<String>,
    online: Option<Code>,
    pinned: bool,
    strikes: u32,
    corrections: u32,
    engine: u32,
    /// The last reply failed verification.
    unverified: bool,
}

impl Task {
    fn enter(&mut self, id: &str) {
        if self.tried.last().map(String::as_str) != Some(id) {
            self.tried.retain(|t| t != id);
            self.tried.push(id.to_string());
            self.strikes = 0;
            self.corrections = 0;
        }
    }
}

/// What the policy remembers about one conversation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversation {
    resident: Option<String>,
    profile: Option<TaskProfile>,
    task: Task,
    current: Option<(Turn, Decision)>,
    last_ms: u64,
    budget: SwapBudget,
}

impl Conversation {
    /// The model this conversation settled on.
    pub fn resident(&self) -> Option<&str> {
        self.resident.as_deref()
    }

    /// The profile of the last turn, to read the next one against.
    pub fn profile(&self) -> Option<&TaskProfile> {
        self.profile.as_ref()
    }

    pub fn budget(&self) -> &SwapBudget {
        &self.budget
    }

    /// Count a load this conversation asked for.
    pub fn record_load(&mut self, load: &Load) {
        self.budget.record(load);
    }

    /// Count time spent serving a turn, which ended at `now_ms`.
    pub fn record_active(&mut self, ms: u64, now_ms: u64) {
        self.budget.active_ms = self.budget.active_ms.saturating_add(ms);
        self.last_ms = self.last_ms.max(now_ms);
    }

    /// The server ran `id` in place of the chosen model.
    pub fn substituted(&mut self, id: &str) {
        if let Some((_, d)) = &mut self.current
            && let Target::Local(chosen) = &mut d.target
        {
            self.task.tried.retain(|t| t != chosen);
            self.task.enter(id);
            *chosen = id.to_string();
            d.tried.clone_from(&self.task.tried);
            self.resident = Some(id.to_string());
        }
    }

    pub fn clear(&mut self) {
        *self = Conversation::default();
    }

    fn idle(&self, now_ms: u64) -> bool {
        self.current.is_some() && now_ms.saturating_sub(self.last_ms) >= IDLE_MS
    }
}

/// What to do with the loaded model once a conversation sits idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Release {
    Unload,
    ReturnTo(String),
}

/// Let go of an idle conversation's model. The next turn chooses afresh.
pub fn idle_release(conv: &mut Conversation, world: &World, now_ms: u64) -> Option<Release> {
    if !conv.idle(now_ms) {
        return None;
    }
    conv.resident.take()?;
    conv.task.pinned = false;
    Some(match &world.chat_model {
        Some(id) if world.get(id).is_some_and(fallback::launchable) => {
            Release::ReturnTo(id.clone())
        }
        _ => Release::Unload,
    })
}

fn effort_level(turn: &Turn, climbed: bool) -> Level {
    let p = &turn.profile;
    let mut level = p.level;
    if p.relation == Relation::Acknowledgement {
        return Level::Light;
    }
    if p.relation == Relation::Correction || climbed {
        level = harder(level);
    }
    if p.strongest {
        level = level.max(Level::Heavy);
    }
    level
}

fn build(conv: &Conversation, turn: &Turn, target: Target, why: Option<Why>) -> Decision {
    let level = effort_level(turn, why == Some(Why::Climb));
    Decision {
        target,
        effort: effort_for(level, None, turn.named_effort.as_deref()),
        level,
        why,
        swap: None,
        tried: conv.task.tried.clone(),
        compact: false,
    }
}

fn keep(conv: &mut Conversation, turn: &Turn, d: Decision) -> Decision {
    conv.last_ms = conv.last_ms.max(turn.now_ms);
    conv.profile = Some(turn.profile);
    conv.current = Some((turn.clone(), d.clone()));
    d
}

fn away(conv: &mut Conversation, turn: &Turn, code: Code) -> Decision {
    let target = if turn.may_go_online() {
        conv.task.online = Some(code);
        Target::Online(code)
    } else {
        Target::Unavailable(code)
    };
    let d = build(conv, turn, target, None);
    keep(conv, turn, d)
}

fn serve(conv: &mut Conversation, world: &World, turn: &Turn, pick: Pick<'_>) -> Decision {
    let id = pick.model.id();
    let swap = conv
        .resident
        .as_deref()
        .filter(|r| *r != id && !is_loaded(pick.model, world))
        .map(|_| match pick.why {
            Why::Upgrade if !exempt(pick.model, world, turn) => Swap::Discretionary,
            _ => Swap::Required,
        });
    conv.task.enter(id);
    conv.resident = Some(id.to_string());
    let mut d = build(conv, turn, Target::Local(id.to_string()), Some(pick.why));
    d.swap = swap;
    let window = pick.model.window(turn.profile.needs.vision);
    d.compact = turn.prompt_tokens.max(turn.profile.needs.min_context) > window
        || !select::holds(pick.model, turn);
    keep(conv, turn, d)
}

fn on<'a>(model: &'a Candidate, why: Why) -> Pick<'a> {
    Pick { model, why }
}

/// The stronger model a task may still climb to.
fn climb<'a>(
    conv: &Conversation,
    pool: &Pool<'a>,
    world: &World,
    turn: &Turn,
) -> Option<&'a Candidate> {
    let t = &world.thresholds;
    let d = turn.profile.domain;
    if conv.task.tried.len() >= MAX_MODELS {
        return None;
    }
    let now = world.get(conv.task.tried.last()?)?.skill(d);
    let top = best(&pool.models, turn, t)?;
    let up = top.skill(d);
    (up > now && !t.tied(up, now)).then_some(top)
}

fn find<'a>(pool: &Pool<'a>, id: Option<&str>) -> Option<&'a Candidate> {
    let id = id?;
    pool.models.iter().copied().find(|c| c.id() == id)
}

/// Whether `next` needs something `before` didn't.
fn harder_need(before: &Turn, next: &Turn) -> bool {
    let (a, b) = (&before.profile.needs, &next.profile.needs);
    (b.vision && !a.vision)
        || (b.tools && !a.tools)
        || (next.media && !before.media)
        || next.content() > before.content()
}

/// Decide where `turn` runs. Later steps of the same turn get the same
/// answer unless they bring a new hard need.
pub fn decide(conv: &mut Conversation, world: &World, turn: &Turn) -> Decision {
    let usable = world.candidates.iter().any(fallback::launchable);
    if turn.scope == Scope::Legacy || (!usable && turn.scope == Scope::Auto) {
        return build(&Conversation::default(), turn, Target::Legacy, None);
    }

    if let Some((before, d)) = &conv.current
        && before.id == turn.id
    {
        let mut again = d.clone();
        if let Some(id) = d.model() {
            if !harder_need(before, turn) {
                again.why = Some(Why::SameTurn);
                again.swap = None;
                return again;
            }
            let id = id.to_string();
            let pool = match fallback::pool(world, turn) {
                Ok(pool) => pool,
                Err(Code::BeyondLocal) => match relaxed(world, turn) {
                    Ok(pool) => pool,
                    Err(code) => return away(conv, turn, code),
                },
                Err(code) => return away(conv, turn, code),
            };
            if let Some(c) = find(&pool, Some(&id)) {
                return serve(conv, world, turn, on(c, Why::SameTurn));
            }
            return match choose(&pool.models, None, turn, world) {
                Some(p) => serve(conv, world, turn, on(p.model, Why::HardNeed)),
                None => away(conv, turn, Code::LocalUnavailable),
            };
        }
        return again;
    }

    let p = turn.profile;
    let prev = conv.profile;
    let fresh_task = p.relation == Relation::New || prev.is_none();
    if conv.idle(turn.now_ms) {
        conv.resident = None;
        conv.task.pinned = false;
    }
    conv.task.engine = 0;
    let unverified = std::mem::take(&mut conv.task.unverified);
    if fresh_task {
        conv.task = Task::default();
    }

    match &turn.choice {
        Some(Choice::Online) => {
            let d = build(conv, turn, Target::ChosenOnline, None);
            return keep(conv, turn, d);
        }
        Some(Choice::Local(id)) => {
            if let Some(c) = world.get(id).filter(|c| fallback::launchable(c)) {
                conv.task = Task {
                    pinned: true,
                    ..Task::default()
                };
                return serve(conv, world, turn, on(c, Why::UserChoice));
            }
        }
        None => {}
    }
    if conv.task.pinned {
        if let Some(c) = conv.resident.as_deref().and_then(|id| world.get(id))
            && fallback::launchable(c)
        {
            return serve(conv, world, turn, on(c, Why::UserChoice));
        }
        conv.task.pinned = false;
    }
    if let Some(code) = conv.task.online {
        if turn.may_go_online() {
            return away(conv, turn, code);
        }
        conv.task.online = None;
    }

    let reread = fresh_task || prev.is_some_and(|b| b.domain != p.domain || p.level > b.level);
    let pool = match fallback::pool(world, turn) {
        Err(Code::BeyondLocal) if !reread => relaxed(world, turn),
        other => other,
    };
    let pool = match pool {
        Ok(pool) => pool,
        Err(code) => return away(conv, turn, code),
    };

    let Some(resident_id) = conv.resident.clone() else {
        // A new conversation or one back from idle.
        conv.task.tried.clear();
        return match choose(&pool.models, world.loaded.as_deref(), turn, world) {
            Some(pick) => serve(conv, world, turn, pick),
            None => away(conv, turn, Code::LocalUnavailable),
        };
    };

    let Some(here) = find(&pool, Some(&resident_id)) else {
        let squeezed = world.busy || world.memory_pressure;
        let why = if squeezed {
            Why::Pressure
        } else {
            Why::HardNeed
        };
        conv.task.tried.clear();
        let from = world.get(&resident_id).map_or(0, |c| c.skill(p.domain));
        let models = if squeezed {
            pool.models.clone()
        } else {
            select::prefer(pool.models.clone(), |c| c.skill(p.domain) >= from)
        };
        return match choose(&models, None, turn, world) {
            Some(pick) => serve(conv, world, turn, on(pick.model, why)),
            None => away(conv, turn, Code::LocalUnavailable),
        };
    };
    conv.task.enter(here.id());

    let identified =
        p.relation == Relation::Correction && prev.is_some_and(|b| reidentifies(&b, &p));
    if identified {
        // Earlier corrections were about another reading of the task.
        conv.task.corrections = 0;
    }
    if unverified || p.relation == Relation::Correction {
        if let Some(up) = climb(conv, &pool, world, turn) {
            return serve(conv, world, turn, on(up, Why::Climb));
        }
        if identified && !unverified {
            if let Some(pick) = needed(&pool, here, world, turn)
                && affordable(conv, pick.model, world, turn)
            {
                conv.task.tried.clear();
                return serve(conv, world, turn, pick);
            }
            return serve(conv, world, turn, on(here, Why::Settled));
        }
        if !unverified {
            conv.task.corrections += 1;
        }
        if (unverified || conv.task.corrections >= STRIKES) && turn.may_go_online() {
            return away(conv, turn, Code::LocalExhausted);
        }
        return serve(conv, world, turn, on(here, Why::Settled));
    }

    let wished = wants_strongest(turn)
        && (fresh_task || prev.is_some_and(|b| !(b.strongest || b.risk.is_some())));
    if (fresh_task || reread || wished) && !p.casual() {
        if let Some(pick) = wanted(&pool, here, world, turn) {
            if affordable(conv, pick.model, world, turn) {
                conv.task.tried.clear();
                return serve(conv, world, turn, pick);
            }
            return serve(conv, world, turn, on(here, Why::OverBudget));
        }
    }
    serve(conv, world, turn, on(here, Why::Settled))
}

/// The pool without judging F2 again.
fn relaxed<'a>(world: &'a World, turn: &Turn) -> Result<Pool<'a>, Code> {
    let mut easier = turn.clone();
    easier.profile.level = easier.profile.level.min(Level::Standard);
    fallback::pool(world, &easier)
}

/// Whether a correction first identifies the task or changes what it is.
fn reidentifies(before: &TaskProfile, now: &TaskProfile) -> bool {
    // The profile lifts every correction outside chat to standard, which
    // says nothing new about the task.
    let was = if before.domain == Domain::Chat {
        before.level
    } else {
        before.level.max(Level::Standard)
    };
    now.domain != before.domain
        || now.level != was
        || (before.confidence < SURE && !before.triaged && now.confidence >= SURE)
}

/// The qualifying model heavy work moves up to whatever it costs.
fn needed<'a>(pool: &Pool<'a>, here: &Candidate, world: &World, turn: &Turn) -> Option<Pick<'a>> {
    let t = &world.thresholds;
    if turn.profile.level < Level::Heavy || qualifies(here, turn, t) {
        return None;
    }
    let pick = choose(&pool.models, None, turn, world)?;
    qualifies(pick.model, turn, t).then_some(on(pick.model, Why::Upgrade))
}

/// A wish for the strongest model, a risky task and heavy work with a
/// qualifying model skip the budget.
fn exempt(to: &Candidate, world: &World, turn: &Turn) -> bool {
    wants_strongest(turn)
        || (turn.profile.level >= Level::Heavy && qualifies(to, turn, &world.thresholds))
}

/// The stronger model this turn would move up to, budget aside.
fn wanted<'a>(pool: &Pool<'a>, here: &Candidate, world: &World, turn: &Turn) -> Option<Pick<'a>> {
    let t = &world.thresholds;
    let p = &turn.profile;
    let have = here.skill(p.domain);
    if let Some(pick) = needed(pool, here, world, turn) {
        return Some(pick);
    }
    let up: Vec<&Candidate> = pool
        .models
        .iter()
        .copied()
        .filter(|c| c.skill(p.domain) > have)
        .collect();
    if up.is_empty() {
        return None;
    }
    if wants_strongest(turn) {
        let pick = choose(&pool.models, None, turn, world)?;
        let gain = pick.model.skill(p.domain).saturating_sub(have);
        return (gain > UPGRADE_GAP).then_some(on(pick.model, Why::Upgrade));
    }
    if qualifies(here, turn, t) {
        return None;
    }
    let short = t.required(p.level).saturating_sub(have);
    let unreliable = p.needs.tools && !here.record.calls_tools(t);
    if short <= UPGRADE_GAP && !unreliable {
        return None;
    }
    let pick = choose(&up, None, turn, world)?;
    if pick.why == Why::BestAvailable
        && pick.model.skill(p.domain).saturating_sub(have) <= UPGRADE_GAP
    {
        return None;
    }
    Some(on(pick.model, Why::Upgrade))
}

/// Quiet hours still hold back heavy work.
fn affordable(conv: &Conversation, to: &Candidate, world: &World, turn: &Turn) -> bool {
    wants_strongest(turn)
        || is_loaded(to, world)
        || (!world.quiet && (exempt(to, world, turn) || conv.budget.allows(to.load_cost())))
}

/// Move the current turn on after `failure`. A verification failure is
/// applied when the next turn of the same task arrives.
pub fn fail(conv: &mut Conversation, world: &World, failure: Failure) -> Option<Decision> {
    let (turn, d) = conv.current.clone()?;
    let Some(id) = d.model().map(str::to_string) else {
        return Some(d);
    };
    let pool = relaxed(world, &turn).unwrap_or(Pool { models: Vec::new() });
    let here = world.get(&id);
    let stay = |conv: &mut Conversation| match here {
        Some(c) => serve(conv, world, &turn, on(c, Why::Retry)),
        None => away(conv, &turn, Code::LocalUnavailable),
    };
    match failure {
        Failure::Verify => {
            conv.task.unverified = true;
            return Some(d);
        }
        Failure::Engine => {
            conv.task.engine += 1;
            if conv.task.engine == 1 && here.is_some() {
                return Some(stay(conv));
            }
            if conv.task.engine <= 2 && !conv.task.pinned {
                let others: Vec<&Candidate> = pool
                    .models
                    .iter()
                    .copied()
                    .filter(|c| !conv.task.tried.iter().any(|t| t == c.id()))
                    .collect();
                if let Some(pick) = choose(&others, None, &turn, world) {
                    conv.task.engine = 2;
                    return Some(serve(conv, world, &turn, on(pick.model, Why::Alternate)));
                }
            }
            return Some(away(conv, &turn, Code::LocalUnavailable));
        }
        Failure::Strike => {
            conv.task.strikes += 1;
            if conv.task.strikes < STRIKES {
                return Some(stay(conv));
            }
        }
        Failure::StruckOut => {}
    }
    if !conv.task.pinned
        && let Some(up) = climb(conv, &pool, world, &turn)
    {
        return Some(serve(conv, world, &turn, on(up, Why::Climb)));
    }
    if turn.may_go_online() {
        return Some(away(conv, &turn, Code::LocalExhausted));
    }
    conv.task.strikes = 0;
    Some(stay(conv))
}
