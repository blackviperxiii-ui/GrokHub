//! The local-first routing policy: which local model serves a user turn, at
//! what effort, and why. Pure: callers pass in what is installed and the
//! time, and keep one [`Conversation`] per chat.
//!
//! [`decide`] runs once per user turn and gives the same answer for later
//! steps of that turn. [`fail`] moves a turn on after a local failure. A turn
//! goes online only with a [`Code`] or by the person's own choice.

mod fallback;
mod select;
mod settle;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use nyx_core::local_facts::routing::{Domain, Level, Thresholds};
use nyx_core::local_skills::record::{valid_speed, CapabilityRecord};

pub use super::local_effort::Effort;
use super::local_fit::{LaunchFacts, Vision};
use super::task_profile::TaskProfile;

pub use fallback::{Code, Failure};
pub use select::{choose, expected_ms, Pick};
pub use settle::{decide, fail, idle_release, Conversation, Load, Release, Swap, SwapBudget};

/// Where a candidate runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Placement {
    #[default]
    Here,
    /// Moved to the CPU to leave the GPU free.
    Cpu,
    /// On a paired device.
    Paired,
}

/// How comparable turns went on one model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcomes {
    pub passed: u32,
    pub tries: u32,
}

/// One installed or paired local model.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub record: CapabilityRecord,
    /// The context it launches with on this computer; 0 when it never can.
    pub context: u64,
    /// The context it launches with for pictures; 0 when it can't see.
    pub vision_context: u64,
    /// It fits the memory free now, counting the loaded model's as free.
    pub fits: bool,
    /// Expected load time when none was measured.
    pub load_ms: u64,
    pub placement: Placement,
    pub outcomes: BTreeMap<Domain, Outcomes>,
}

impl Candidate {
    /// A candidate from its record, and its launch facts when known.
    pub fn new(mut record: CapabilityRecord, facts: Option<&LaunchFacts>) -> Self {
        let mut context = record.usable_context;
        let mut vision_context = if record.vision { context } else { 0 };
        if let Some(f) = facts {
            context = f.context();
            vision_context = match &f.vision {
                Vision::Loaded => context,
                Vision::Installed { ctx, .. } => *ctx,
                Vision::Unavailable(_) => 0,
            };
            if let Some(speed) = f.ceiling.and_then(|c| valid_speed(c.prefill_tok_s)) {
                record.measured.prefill_tok_s = Some(speed);
            }
        }
        Candidate {
            record,
            context,
            vision_context,
            fits: context > 0,
            load_ms: 0,
            placement: Placement::Here,
            outcomes: BTreeMap::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    pub fn skill(&self, domain: Domain) -> u8 {
        self.record.skill(domain)
    }

    pub fn window(&self, vision: bool) -> u64 {
        if vision {
            self.vision_context
        } else {
            self.context
        }
    }

    pub fn load_cost(&self) -> u64 {
        self.record.measured.load_ms.unwrap_or(self.load_ms)
    }
}

/// What this computer offers at the moment of a decision.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct World {
    pub candidates: Vec<Candidate>,
    pub thresholds: Thresholds,
    /// The model loaded now, whichever chat loaded it.
    pub loaded: Option<String>,
    /// The model an idle release returns to. `None` unloads.
    pub chat_model: Option<String>,
    /// A game or sustained contention is active.
    pub busy: bool,
    /// Memory is short, so a chat may move to a smaller model.
    pub memory_pressure: bool,
    /// A local helper covers audio or media generation.
    pub media_helper: bool,
    /// Quiet hours: no discretionary swaps.
    pub quiet: bool,
}

impl World {
    pub fn get(&self, id: &str) -> Option<&Candidate> {
        self.candidates.iter().find(|c| c.id() == id)
    }
}

/// Whether the policy applies and may go online.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    Auto,
    /// Private, offline, 18+ and local-only turns.
    LocalOnly,
    /// The person prefers the cloud or the dial isn't on Auto.
    Legacy,
}

/// The person's explicit choice for a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Online,
    Local(String),
}

/// One user turn as the policy sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// The same id for every step of one user turn.
    pub id: u64,
    pub profile: TaskProfile,
    pub now_ms: u64,
    pub scope: Scope,
    pub choice: Option<Choice>,
    /// The whole prompt before compaction.
    pub prompt_tokens: u64,
    /// Prompt tokens the loaded model already holds.
    pub cached_tokens: u64,
    /// Content the task must see at once after compaction. `None` reads
    /// [`Needs::content`](super::task_profile::Needs).
    pub content_tokens: Option<u64>,
    /// The task needs audio or media generation.
    pub media: bool,
    /// An effort the person named.
    pub named_effort: Option<String>,
}

impl Turn {
    pub fn new(id: u64, profile: TaskProfile, now_ms: u64) -> Self {
        Turn {
            id,
            profile,
            now_ms,
            scope: Scope::Auto,
            choice: None,
            prompt_tokens: profile.needs.content,
            cached_tokens: 0,
            content_tokens: None,
            media: false,
            named_effort: None,
        }
    }

    pub fn content(&self) -> u64 {
        self.content_tokens.unwrap_or(self.profile.needs.content)
    }

    /// Whether an automatic online route is allowed at all.
    pub fn may_go_online(&self) -> bool {
        self.scope == Scope::Auto && !self.profile.casual()
    }
}

/// Where a turn runs. An online route can't be built without a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Local(String),
    Online(Code),
    /// The person chose to go online.
    ChosenOnline,
    /// Nothing local can serve and online isn't allowed.
    Unavailable(Code),
    /// Out of scope: the existing router decides.
    Legacy,
}

/// Why a local model was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The resident model qualifies.
    Resident,
    /// The quickest qualifying model.
    Cheapest,
    /// The strongest model for the domain.
    Strongest,
    /// Nothing qualifies, so the strongest serves.
    BestAvailable,
    /// A later step of the same turn.
    SameTurn,
    /// The conversation stays on its model.
    Settled,
    /// A new task needs a stronger model.
    Upgrade,
    /// An upgrade would exceed the swap budget.
    OverBudget,
    /// The resident model lacks vision, context or tools.
    HardNeed,
    /// A stronger model after a failure or correction.
    Climb,
    /// The same model again after a failure.
    Retry,
    /// Another model after the engine failed twice.
    Alternate,
    /// A smaller placement under pressure.
    Pressure,
    UserChoice,
}

impl Why {
    pub fn id(self) -> &'static str {
        match self {
            Why::Resident => "resident",
            Why::Cheapest => "cheapest",
            Why::Strongest => "strongest",
            Why::BestAvailable => "best_available",
            Why::SameTurn => "same_turn",
            Why::Settled => "settled",
            Why::Upgrade => "upgrade",
            Why::OverBudget => "over_budget",
            Why::HardNeed => "hard_need",
            Why::Climb => "climb",
            Why::Retry => "retry",
            Why::Alternate => "alternate",
            Why::Pressure => "pressure",
            Why::UserChoice => "user_choice",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub target: Target,
    pub effort: Effort,
    /// The level `effort` came from, for [`super::local_effort::TaskGuard`].
    pub level: Level,
    /// Set for every local target.
    pub why: Option<Why>,
    /// The kind of model change this decision makes, if any.
    pub swap: Option<Swap>,
    /// Local models this task ran on, oldest first.
    pub tried: Vec<String>,
    /// The prompt has to be compacted to fit.
    pub compact: bool,
}

impl Decision {
    pub fn model(&self) -> Option<&str> {
        match &self.target {
            Target::Local(id) => Some(id),
            _ => None,
        }
    }

    pub fn fallback(&self) -> Option<Code> {
        match self.target {
            Target::Online(code) => Some(code),
            _ => None,
        }
    }

    /// The rule id for the route record.
    pub fn reason(&self) -> String {
        match (&self.target, self.why) {
            (Target::Online(code), _) => format!("fallback:{}", code.id()),
            (Target::ChosenOnline, _) => "fallback:user_choice".into(),
            (Target::Unavailable(code), _) => format!("policy:unavailable:{}", code.id()),
            (Target::Local(_), Some(why)) => format!("policy:{}", why.id()),
            (Target::Local(_), None) | (Target::Legacy, _) => "policy:legacy".into(),
        }
    }
}
