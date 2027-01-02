//! What a project chat's helper may spend: turns and time that follow the
//! size of its task, and more of both while it makes progress.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use super::{child_turns, wall, EXPLORE_TURNS, EXPLORE_WALL, GENERAL_TURNS, GENERAL_WALL};
use crate::post_check::Ran;
use crate::work_order::{Size, WorkOrder};

/// Turns and time together grow to at most this many times the first share.
const GROWTH: u32 = 4;
/// The latest calls that show whether a helper still makes progress.
const WINDOW: usize = 10;
/// How many of those must be progress.
const ENOUGH: usize = 3;
/// Turns one step or one changed file of a task adds.
const TURNS_PER_PART: u32 = 8;
const TURNS_MAX: u32 = 160;

/// The share a helper starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budget {
    pub turns: u32,
    pub wall: Duration,
    /// Whether progress earns more.
    pub grows: bool,
    /// The turns it may grow to.
    pub most: u32,
}

/// The budget of a helper of a chat capped at `parent_max` turns. `sized`
/// is false when nobody named the order's size, so its content decides.
pub(crate) fn budget(
    parent_max: u32,
    explore: bool,
    order: Option<&WorkOrder>,
    sized: bool,
) -> Budget {
    let (turns, time) = match order {
        _ if explore => (EXPLORE_TURNS, EXPLORE_WALL),
        None => (GENERAL_TURNS, GENERAL_WALL),
        Some(order) => {
            let parts = order.steps.len().max(order.target.writes.len());
            let parts = u32::try_from(parts).unwrap_or(u32::MAX);
            let size = match order.size {
                Size::Medium if !sized && (parts >= 6 || order.goal.len() > 3000) => Size::Large,
                size => size,
            };
            let (turns, minutes) = match size {
                Size::Small => (25, 10),
                Size::Medium => (GENERAL_TURNS, 15),
                Size::Large => (80, 30),
            };
            let turns = turns.max(parts.saturating_mul(TURNS_PER_PART).min(TURNS_MAX));
            let time = Duration::from_secs(minutes * 60)
                .max(Duration::from_secs(u64::from(turns) * 45 / 2));
            (turns, time)
        }
    };
    let most = turns.saturating_mul(GROWTH);
    let (turns, most) = match parent_max {
        0 => (turns, most),
        cap => (turns.min(cap), most.min(cap)),
    };
    Budget {
        turns,
        wall: time,
        grows: most > turns,
        most,
    }
}

impl Budget {
    /// The budget every helper outside a project chat has.
    pub fn fixed(parent_max: u32, explore: bool) -> Self {
        let turns = child_turns(parent_max, explore);
        Self {
            turns,
            wall: wall(explore),
            grows: false,
            most: turns,
        }
    }

    /// This budget held to `own` turns, which the helper's definition set.
    pub fn held_to(self, own: u32) -> Self {
        Self {
            turns: self.turns.min(own),
            grows: false,
            most: self.turns.min(own),
            ..self
        }
    }

    fn step(&self) -> u32 {
        (self.turns / 2).max(1)
    }

    /// The turns a helper that used `used` gets next, or `None` when it
    /// stops here.
    pub fn more_turns(&self, used: u32, ran: &[Ran]) -> Option<u32> {
        let left = self.most.saturating_sub(used);
        (self.grows && left > 0 && progressing(ran)).then(|| self.step().min(left))
    }
}

fn key(name: &str, text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (name, text.trim()).hash(&mut hasher);
    hasher.finish()
}

/// Which calls were progress, in order. A call that worked and was not made
/// before is; so is a command that runs again after a new edit.
#[derive(Default)]
struct Seen {
    calls: HashSet<u64>,
    edited: bool,
}

impl Seen {
    fn note(&mut self, name: &str, args: &str) -> bool {
        if crate::drive::is_session_tool(name) {
            return false;
        }
        let shell = name == "run_terminal_command";
        let new = self.calls.insert(key(name, args));
        if crate::tools::file_ops::is_file_change(name) {
            self.edited |= new;
            return new;
        }
        if shell {
            return std::mem::take(&mut self.edited) || new;
        }
        new
    }
}

/// Whether enough of the latest calls in `ran` were progress.
pub(crate) fn progressing(ran: &[Ran]) -> bool {
    let mut seen = Seen::default();
    let from = ran.len().saturating_sub(WINDOW);
    let mut count = 0;
    for (at, call) in ran.iter().enumerate() {
        if call.ok && seen.note(&call.name, &call.args) && at >= from {
            count += 1;
        }
    }
    count >= ENOUGH
}

/// The time a foreground helper has, moved on while it makes progress.
pub(crate) struct Clock {
    budget: Budget,
    start: Instant,
    deadline: Instant,
    seen: Seen,
    open: std::collections::HashMap<String, String>,
    /// Calls that ended in this share, and how many were progress.
    calls: usize,
    made: usize,
}

impl Clock {
    pub fn new(budget: Budget, now: Instant) -> Self {
        Self {
            budget,
            start: now,
            deadline: now + budget.wall,
            seen: Seen::default(),
            open: Default::default(),
            calls: 0,
            made: 0,
        }
    }

    pub fn note(&mut self, ev: &crate::LoopEvent) {
        let crate::LoopEvent::Tool {
            id,
            name,
            status,
            detail,
            ..
        } = ev
        else {
            return;
        };
        if status == "in_progress" {
            self.open.insert(id.clone(), detail.clone());
            return;
        }
        if status != "completed" && status != "failed" {
            return;
        }
        let args = self.open.remove(id).unwrap_or_default();
        if crate::drive::is_session_tool(name) {
            return;
        }
        self.calls += 1;
        if status == "completed" && self.seen.note(name, &args) {
            self.made += 1;
        }
    }

    /// When the helper is out of time, seen from `now`.
    pub fn deadline(&mut self, now: Instant) -> Instant {
        if !self.budget.grows || now < self.deadline {
            return self.deadline;
        }
        let step = self.budget.wall / 2;
        let end = self.start + self.budget.wall * GROWTH;
        // A few long commands are progress too.
        let enough = self.made >= ENOUGH || (self.made > 0 && self.made == self.calls);
        if enough && self.deadline < end {
            self.deadline = (self.deadline + step).min(end);
            self.calls = 0;
            self.made = 0;
        }
        self.deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(clock: &mut Clock, id: &str, path: &str, status: &str) {
        for (status, detail) in [("in_progress", path), (status, "")] {
            let ev = crate::LoopEvent::Tool {
                id: id.into(),
                name: "read_file".into(),
                status: status.into(),
                detail: detail.into(),
                image: None,
            };
            clock.note(&ev);
        }
    }

    fn order(size: &str, steps: usize) -> WorkOrder {
        let steps: Vec<String> = (0..steps).map(|i| format!("step {i}")).collect();
        serde_json::from_value(serde_json::json!({"goal": "g", "size": size, "steps": steps, "target": {}, "acceptance": [], "report": {"format": "markdown"}}))
            .unwrap()
    }

    fn share(b: Budget) -> (u32, u64, u32) {
        (b.turns, b.wall.as_secs() / 60, b.most)
    }

    #[test]
    fn the_first_share_follows_the_orders_size() {
        let of = |size, steps, sized| share(budget(0, false, Some(&order(size, steps)), sized));
        assert_eq!(of("small", 0, true), (25, 10, 100));
        assert_eq!(of("medium", 0, true), (40, 15, 160));
        assert_eq!(of("large", 0, true), (80, 30, 320));
        assert_eq!(of("medium", 6, false), (80, 30, 320));
        assert_eq!(of("medium", 6, true), (48, 18, 192));
        assert_eq!(share(budget(0, true, None, false)), (20, 5, 80));
        assert_eq!(share(budget(50, false, None, false)), (40, 15, 50));
        assert!(!budget(12, false, None, false).grows);
    }

    #[test]
    fn time_grows_only_while_the_helper_makes_progress() {
        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut clock = Clock::new(budget(0, false, None, false), start);
        for i in 0..3 {
            call(&mut clock, &i.to_string(), &format!("f{i}"), "completed");
        }
        assert_eq!(clock.deadline(at(15)), at(15) + Duration::from_secs(450));
        // The same files again earn nothing.
        for i in 0..3 {
            call(&mut clock, &i.to_string(), &format!("f{i}"), "completed");
        }
        assert_eq!(clock.deadline(at(23)), at(15) + Duration::from_secs(450));

        let mut idle = Clock::new(budget(0, false, None, false), start);
        for i in 0..5 {
            call(&mut idle, &i.to_string(), &format!("f{i}"), "failed");
        }
        assert_eq!(idle.deadline(at(15)), at(15));

        let mut fixed = Clock::new(Budget::fixed(0, false), start);
        for i in 0..5 {
            call(&mut fixed, &i.to_string(), &format!("f{i}"), "completed");
        }
        assert_eq!(fixed.deadline(at(15)), at(15));
    }
}
