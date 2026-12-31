//! Router-wide model stickiness: keep the conversation (or coding task) on
//! one model by default, and switch only for warranted reasons.
//!
//! Casual stickiness from #3651 is a special case of this policy. Exploration
//! and near-tie score flips are not warrants.
//!
//! Per-conversation residency ([`ResidencyState`]) is the single source of
//! truth for which local model a chat stays on. The upper router and the
//! sidecar swap planner both honor it so a casual conversation cannot change
//! models between turns without a warranted trigger.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use super::ask::AskKind;

/// Turns a model must serve in a conversation before a score-only swap
/// (BestFor / bandit / near-tie) is allowed. Hard warrants bypass this.
pub const MIN_DWELL_TURNS: u32 = 2;

/// Consecutive keyword-only task-class signals required before a
/// [`SwapTrigger::TaskClassSustained`] swap. Structural signals swap at once.
pub const KEYWORD_SHIFT_TURNS: u32 = 2;

/// Calm casual turns after a complex step-up before dropping back to the
/// resident light model (one step-down per task; no flapping).
pub const COMPLEX_DROP_BACK_TURNS: u32 = 2;

/// Cap on remembered residency rows (conversation ids only; never text).
const RESIDENCY_CAP: usize = 256;

/// Stable reason codes for Learning event log + route tips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    /// Casual / light chat → coding, reasoning, tools, or other heavy work.
    TaskClass,
    /// Current model failed, timed out, or a quality gate failed.
    Failure,
    /// Context would overflow the sticky model's window.
    ContextOverflow,
    /// Game, contention, battery, or VRAM pressure.
    Hardware,
    /// User named a model or hit Retry on Frontier.
    UserPick,
    /// Sticky model gone, cooling, or benched.
    Unavailable,
    /// Leave a Reasoning variant for everyday chat.
    LeaveReasoner,
    /// Conversation / task start (first pick, not a mid-flight flap).
    TaskStart,
    /// Picture / vision needs a model that can see.
    Vision,
    /// Genuinely complex multi-step / agentic work needs a stronger model.
    Complex,
    /// Plain-prose coding request needs the best capable coding model (same turn).
    Coding,
}

impl SwitchReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::TaskClass => "sticky:switch:task_class",
            Self::Failure => "sticky:switch:failure",
            Self::ContextOverflow => "sticky:switch:context",
            Self::Hardware => "sticky:switch:hardware",
            Self::UserPick => "sticky:switch:user_pick",
            Self::Unavailable => "sticky:switch:unavailable",
            Self::LeaveReasoner => "sticky:switch:leave_reasoner",
            Self::TaskStart => "sticky:switch:task_start",
            Self::Vision => "sticky:switch:vision",
            Self::Complex => "sticky:switch:complex",
            Self::Coding => "sticky:switch:coding",
        }
    }

    pub fn plain(self) -> &'static str {
        match self {
            Self::TaskClass => "Switched because this ask needs a different kind of model.",
            Self::Failure => "Switched because the previous model failed or timed out.",
            Self::ContextOverflow => "Switched because this chat outgrew the previous model.",
            Self::Hardware => "Switched because this computer is busy, gaming, or low on memory.",
            Self::UserPick => "Switched because you picked a model or retried on Frontier.",
            Self::Unavailable => "Switched because the previous model is unavailable.",
            Self::LeaveReasoner => "Switched back to the everyday chat model.",
            Self::TaskStart => "Picked a model for this conversation or task.",
            Self::Vision => {
                "Switched because this ask has a picture the previous model can't read."
            }
            Self::Complex => {
                "Switched because this ask needs a stronger model for multi-step work."
            }
            Self::Coding => "Switched to a coding model because this ask is a coding task.",
        }
    }
}

/// True when this ask kind is everyday / light chat (session should prefer
/// the casual everyday model, not a coding or reasoning specialist).
pub fn is_casual_kind(kind: AskKind) -> bool {
    matches!(
        kind,
        AskKind::Greeting
            | AskKind::QuickFact
            | AskKind::Chat
            | AskKind::Creative
            | AskKind::Explain
    )
}

/// True when the ask kind is coding / agentic work that should keep its
/// specialist across turns.
pub fn is_coding_kind(kind: AskKind) -> bool {
    matches!(
        kind,
        AskKind::CodeSmall | AskKind::CodeMulti | AskKind::Debug | AskKind::Plan | AskKind::Design
    )
}

/// A genuine task-class change that warrants leaving the sticky model
/// (casual ↔ coding/reasoning), not a same-lane follow-up.
pub fn task_class_changed(prev: Option<AskKind>, next: AskKind) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    if prev == next {
        return false;
    }
    let prev_casual = is_casual_kind(prev);
    let next_casual = is_casual_kind(next);
    if prev_casual != next_casual {
        return true;
    }
    // Math / Research are their own lanes relative to coding and chat.
    matches!(prev, AskKind::Math | AskKind::Research)
        != matches!(next, AskKind::Math | AskKind::Research)
}

/// Mid-conversation: the chat already has a sticky model and at least one
/// settled turn. Bandit exploration is disabled here.
pub fn mid_conversation(session_turns: u32) -> bool {
    session_turns >= 1
}

/// Score-only swaps need both a clear margin and a minimum dwell.
pub fn score_swap_allowed(session_turns_on_model: u32) -> bool {
    session_turns_on_model >= MIN_DWELL_TURNS
}

/// Planner + executor model pins for one coding task (Planner/Executor path).
/// Each role sticks to its first pick; only an escalation warrant (rescue /
/// failure) may change a pin, and that switch is logged.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CodingTaskPins {
    pub planner: Option<String>,
    pub executor: Option<String>,
}

impl CodingTaskPins {
    /// Bind the planner model for this task. Without `escalate`, later
    /// proposals are ignored and the first pick is returned.
    pub fn bind_planner(&mut self, proposed: &str, escalate: bool) -> String {
        Self::bind(&mut self.planner, proposed, escalate)
    }

    /// Bind the executor model for this task. Strikes reuse the pin; only an
    /// escalation warrant may swap.
    pub fn bind_executor(&mut self, proposed: &str, escalate: bool) -> String {
        Self::bind(&mut self.executor, proposed, escalate)
    }

    fn bind(slot: &mut Option<String>, proposed: &str, escalate: bool) -> String {
        let proposed = proposed.trim();
        if proposed.is_empty() {
            return slot.clone().unwrap_or_default();
        }
        match slot.as_deref() {
            None => {
                *slot = Some(proposed.to_string());
                proposed.to_string()
            }
            Some(pinned) if pinned == proposed => proposed.to_string(),
            Some(pinned) if !escalate => pinned.to_string(),
            Some(pinned) => {
                note_switch(pinned, proposed, SwitchReason::Failure);
                *slot = Some(proposed.to_string());
                proposed.to_string()
            }
        }
    }
}

/// Record a model switch in the Learning event log (ids + reason code only;
/// never the user's words).
pub fn note_switch(from_id: &str, to_id: &str, reason: SwitchReason) {
    if from_id == to_id || from_id.is_empty() || to_id.is_empty() {
        return;
    }
    if !nyx_core::learn::events::started() {
        return;
    }
    let now_ms = super::local_sidecar::unix_ms();
    let rec_gen = nyx_core::learn::hub::recording_generation().unwrap_or(0);
    let ctx_hash = nyx_core::learn::hub::context().context_hash();
    let code = reason.code();
    let did = format!("sticky:{code}:{from_id}:{to_id}:{now_ms}");
    let features = format!(
        r#"{{"from":{from},"to":{to},"reason":{reason},"lane":"sticky"}}"#,
        from = serde_json::to_string(from_id).unwrap_or_else(|_| "\"\"".into()),
        to = serde_json::to_string(to_id).unwrap_or_else(|_| "\"\"".into()),
        reason = serde_json::to_string(code).unwrap_or_else(|_| "\"\"".into()),
    );
    let rec = nyx_core::learn::events::DecisionRecord::new(
        did,
        now_ms,
        "model_sticky",
        1,
        to_id.to_string(),
        vec![from_id.to_string(), to_id.to_string()],
        None,
        false,
        ctx_hash,
        nyx_core::learn::events::CONTEXT_SCHEMA_VERSION,
        features,
        Vec::new(),
        nyx_core::learn::events::EligibilityFlags {
            guard: false,
            holdout: false,
            privacy_stage: 0,
        },
        rec_gen,
        true,
        None,
    );
    nyx_core::learn::events::record_decision(rec);
}

// ---------------------------------------------------------------- residency

/// Which work lane a conversation is resident on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResidencyLane {
    Casual,
    Coding,
    Reasoning,
    Research,
    Adult,
    UserPinned,
}

impl ResidencyLane {
    pub fn code(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::Coding => "coding",
            Self::Reasoning => "reasoning",
            Self::Research => "research",
            Self::Adult => "adult",
            Self::UserPinned => "user_pinned",
        }
    }

    /// Map an ask kind onto a residency lane.
    pub fn from_ask(kind: AskKind) -> Self {
        if is_casual_kind(kind) {
            Self::Casual
        } else if is_coding_kind(kind) {
            Self::Coding
        } else if matches!(kind, AskKind::Math) {
            Self::Reasoning
        } else if matches!(kind, AskKind::Research) {
            Self::Research
        } else {
            Self::Casual
        }
    }
}

/// Why a local model may change inside an active conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwapTrigger {
    /// Sustained task-class change (structural at once, or keyword ≥ 2 turns).
    TaskClassSustained,
    /// Load error, OOM, crash, timeout, or hard empty/looping output.
    RealFailure,
    /// Required tokens above 85% of the loaded model's actual window.
    ContextOverflow,
    /// Game, starved memory, battery/thermal step-down, or the model no longer fits.
    HardwareContention,
    /// User named a model, retried on Frontier, forced a Settings pick, or asked for a chat tier.
    UserPick,
    /// Picture attachment needs a vision-capable installed local model (same turn).
    VisionRequired,
    /// Genuinely complex multi-step / agentic work needs a stronger model (same turn).
    ComplexTask,
    /// Plain-prose coding request needs the best capable coding model (same turn).
    CodingIntent,
}

impl SwapTrigger {
    pub fn code(self) -> &'static str {
        match self {
            Self::TaskClassSustained => "residency:swap:task_class",
            Self::RealFailure => "residency:swap:failure",
            Self::ContextOverflow => "residency:swap:context",
            Self::HardwareContention => "residency:swap:hardware",
            Self::UserPick => "residency:swap:user_pick",
            Self::VisionRequired => "residency:swap:vision",
            Self::ComplexTask => "residency:swap:complex",
            Self::CodingIntent => "residency:swap:coding",
        }
    }

    /// The matching [`SwitchReason`] / `sticky:switch:*` code for route-why text.
    pub fn switch_reason(self) -> SwitchReason {
        match self {
            Self::TaskClassSustained => SwitchReason::TaskClass,
            Self::RealFailure => SwitchReason::Failure,
            Self::ContextOverflow => SwitchReason::ContextOverflow,
            Self::HardwareContention => SwitchReason::Hardware,
            Self::UserPick => SwitchReason::UserPick,
            Self::VisionRequired => SwitchReason::Vision,
            Self::ComplexTask => SwitchReason::Complex,
            Self::CodingIntent => SwitchReason::Coding,
        }
    }

    /// `sticky:switch:*` code shared with the Learning log and the UI tooltip.
    pub fn sticky_code(self) -> &'static str {
        self.switch_reason().code()
    }

    /// Plain-English route-why line for this trigger.
    pub fn plain(self) -> &'static str {
        self.switch_reason().plain()
    }

    /// Triggers that may override a held residency lock inside the sidecar planner.
    pub fn overrides_lock(self) -> bool {
        matches!(
            self,
            Self::RealFailure
                | Self::ContextOverflow
                | Self::HardwareContention
                | Self::UserPick
                | Self::VisionRequired
                | Self::ComplexTask
                | Self::CodingIntent
        )
    }

    /// Specialist capability overrides (vision / complex / coding): same-turn, no 2-turn wait.
    pub fn is_specialist(self) -> bool {
        matches!(
            self,
            Self::VisionRequired | Self::ComplexTask | Self::CodingIntent
        )
    }
}

/// Per-conversation record of the resident local model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidencyState {
    pub model_id: String,
    pub lane: ResidencyLane,
    pub turn_index: u32,
    pub turns_on_model: u32,
    /// Keyword-only pending lane shift and consecutive count.
    pub pending_shift: Option<(ResidencyLane, u32)>,
    pub last_activity_ms: u64,
    /// Light / casual model id before a complex step-up (drop-back target).
    pub base_model: Option<String>,
    /// Consecutive calm casual turns after a complex step-up.
    pub calm_after_specialist: u32,
}

/// Evidence code emitted on the calm turn that drops back from a complex step-up.
pub const EVIDENCE_COMPLEX_DROP_BACK: &str = "complex_drop_back";

/// Distinct action the sidecar planner takes for a residency decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResidencyPlannerAction {
    /// Hold the currently resident model.
    Hold,
    /// No residency hold (e.g. structural task-class shift).
    Allow,
    /// Break the lock for a hard or specialist trigger.
    Override(SwapTrigger),
    /// Return to the recorded base model after a complex step-up settles.
    DropBack(String),
}

/// One-turn decision from [`evaluate_residency`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidencyDecision {
    pub target_model: String,
    pub keep_loaded: bool,
    pub swap_trigger: Option<SwapTrigger>,
    /// Stable evidence code (never raw user text).
    pub evidence: &'static str,
}

impl ResidencyDecision {
    /// True when this decision returns from a complex step-up to the recorded base model.
    pub fn is_drop_back(&self) -> bool {
        self.evidence == EVIDENCE_COMPLEX_DROP_BACK && !self.target_model.is_empty()
    }

    /// Classified planner action so drop-back is never confused with a complex step-up.
    pub fn planner_action(&self) -> ResidencyPlannerAction {
        if self.is_drop_back() {
            ResidencyPlannerAction::DropBack(self.target_model.clone())
        } else if let Some(trigger) = self.swap_trigger.filter(|t| t.overrides_lock()) {
            ResidencyPlannerAction::Override(trigger)
        } else if self.keep_loaded {
            ResidencyPlannerAction::Hold
        } else {
            ResidencyPlannerAction::Allow
        }
    }

    /// True when the sidecar planner must consult residency this turn.
    ///
    /// Keep-loaded decisions hold the lock. Drop-back and hard overrides
    /// ([`SwapTrigger::overrides_lock`]) also keep the lock flag so
    /// [`super::local_swap::plan`] sees the exact planner action — without
    /// letting light_start / best_for step-ups sneak in first.
    pub fn locks_sidecar(&self) -> bool {
        self.keep_loaded
            || self.is_drop_back()
            || self.swap_trigger.is_some_and(|t| t.overrides_lock())
    }
}

/// Inputs for one residency evaluation. Ids and flags only — never user text.
#[derive(Debug, Clone, Copy)]
pub struct ResidencyInput<'a> {
    pub conversation_id: &'a str,
    pub now_ms: u64,
    /// Model the chat is already on (sticky / loaded), when known.
    pub resident_model: Option<&'a str>,
    /// Model this turn would otherwise pick (cold start or proposed).
    pub proposed_model: Option<&'a str>,
    pub lane: ResidencyLane,
    /// Structural coding / plan / design evidence this turn.
    pub structural: bool,
    /// Non-chat kind came from keyword cues only (no structural evidence).
    pub keyword_only_shift: bool,
    pub real_failure: bool,
    pub context_overflow: bool,
    pub hardware_contention: bool,
    pub user_pick: bool,
    /// Loaded model can answer casual chat (`local_ladder::fits_casual`).
    pub loaded_fits_casual: bool,
    /// Newest user turn carries an image attachment.
    pub vision_required: bool,
    /// Conservative complex / multi-step / agentic signal (never length alone).
    pub complex_task: bool,
    /// Plain-prose coding request on the newest user turn (no fence, path, or trace).
    pub coding_intent: bool,
}

/// Conservative complexity gate used by [`evaluate_residency`] and live routing.
///
/// True only for explicit multi-step / agentic work, several planned tools, a
/// structural hard ask (Plan / Design / CodeMulti) above a difficulty floor, or
/// a real weak-answer escalation. Greetings, short chat, and length alone never
/// qualify.
pub fn complex_task_signal(
    agentic: bool,
    planned_tools: u32,
    kind: Option<AskKind>,
    structural: bool,
    difficulty: f64,
    escalated: bool,
) -> bool {
    if agentic {
        return true;
    }
    if planned_tools >= 3 {
        return true;
    }
    if escalated {
        return true;
    }
    if structural
        && difficulty >= 0.55
        && matches!(
            kind,
            Some(AskKind::Plan | AskKind::Design | AskKind::CodeMulti)
        )
    {
        return true;
    }
    false
}

static RESIDENCY: Mutex<Option<BTreeMap<String, ResidencyState>>> = Mutex::new(None);
static LAST_DECISION: Mutex<Option<BTreeMap<String, ResidencyDecision>>> = Mutex::new(None);

fn residency_map() -> MutexGuard<'static, Option<BTreeMap<String, ResidencyState>>> {
    RESIDENCY.lock().unwrap_or_else(|e| e.into_inner())
}

fn decision_map() -> MutexGuard<'static, Option<BTreeMap<String, ResidencyDecision>>> {
    LAST_DECISION.lock().unwrap_or_else(|e| e.into_inner())
}

/// Current residency for a conversation, if any.
pub fn residency(conversation_id: &str) -> Option<ResidencyState> {
    if conversation_id.is_empty() {
        return None;
    }
    residency_map()
        .as_ref()
        .and_then(|m| m.get(conversation_id).cloned())
}

/// Forget residency for tests / a wiped chat.
pub fn clear_residency(conversation_id: &str) {
    if conversation_id.is_empty() {
        return;
    }
    if let Some(m) = residency_map().as_mut() {
        m.remove(conversation_id);
    }
    if let Some(m) = decision_map().as_mut() {
        m.remove(conversation_id);
    }
}

/// Last [`evaluate_residency`] decision for this conversation (this turn).
pub fn last_decision(conversation_id: &str) -> Option<ResidencyDecision> {
    if conversation_id.is_empty() {
        return None;
    }
    decision_map()
        .as_ref()
        .and_then(|m| m.get(conversation_id).cloned())
}

fn remember_decision(conversation_id: &str, decision: &ResidencyDecision) {
    if conversation_id.is_empty() {
        return;
    }
    let mut g = decision_map();
    let m = g.get_or_insert_with(BTreeMap::new);
    if m.len() >= RESIDENCY_CAP && !m.contains_key(conversation_id) {
        if let Some(old) = m.keys().next().cloned() {
            m.remove(&old);
        }
    }
    m.insert(conversation_id.to_string(), decision.clone());
}

#[cfg(test)]
pub fn clear_all_residency() {
    *residency_map() = None;
    *decision_map() = None;
}

fn store_residency(conversation_id: &str, state: ResidencyState) {
    if conversation_id.is_empty() {
        return;
    }
    let mut g = residency_map();
    let m = g.get_or_insert_with(BTreeMap::new);
    if m.len() >= RESIDENCY_CAP && !m.contains_key(conversation_id) {
        // Drop the oldest by last_activity_ms.
        if let Some(old) = m
            .iter()
            .min_by_key(|(_, s)| s.last_activity_ms)
            .map(|(k, _)| k.clone())
        {
            m.remove(&old);
        }
    }
    m.insert(conversation_id.to_string(), state);
}

/// Evaluate and update per-conversation residency for this user turn.
pub fn evaluate_residency(input: ResidencyInput<'_>) -> ResidencyDecision {
    let conversation_id = input.conversation_id;
    let prior = residency(conversation_id);
    let decision = evaluate_residency_inner(input);
    remember_decision(conversation_id, &decision);
    // Capture a structured swap context for routing.jsonl (ids + codes only).
    let trigger = match decision.swap_trigger {
        Some(t) => t.code(),
        None if prior.is_none() => "cold_start",
        None => "none",
    };
    let turn_index = residency(conversation_id)
        .map(|s| s.turn_index)
        .unwrap_or(1);
    let from_model = prior
        .map(|p| p.model_id)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            decision.swap_trigger.and_then(|_| {
                input
                    .resident_model
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
            })
        });
    super::light_start::set_pending_swap(super::light_start::PendingSwap {
        conversation_hash: super::light_start::conversation_hash(conversation_id),
        turn_index,
        from_model,
        to_model: decision.target_model.clone(),
        trigger: trigger.to_string(),
        evidence: decision.evidence.to_string(),
    });
    decision
}

fn evaluate_residency_inner(input: ResidencyInput<'_>) -> ResidencyDecision {
    let prior = residency(input.conversation_id);
    let proposed = input
        .proposed_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(input
            .resident_model
            .map(str::trim)
            .filter(|s| !s.is_empty()))
        .unwrap_or("");

    // Hard overrides always win.
    if input.user_pick {
        let target = if proposed.is_empty() {
            prior
                .as_ref()
                .map(|p| p.model_id.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            proposed.to_string()
        };
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::UserPick),
            evidence: "user_pick",
        };
        commit_swap(input, prior.as_ref(), &target, input.lane, &decision);
        return decision;
    }
    if input.real_failure {
        let target = proposed.to_string();
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::RealFailure),
            evidence: "real_failure",
        };
        commit_swap(input, prior.as_ref(), &target, input.lane, &decision);
        return decision;
    }
    if input.context_overflow {
        let target = proposed.to_string();
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::ContextOverflow),
            evidence: "context_overflow",
        };
        commit_swap(input, prior.as_ref(), &target, input.lane, &decision);
        return decision;
    }
    if input.hardware_contention {
        let target = proposed.to_string();
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::HardwareContention),
            evidence: "hardware",
        };
        commit_swap(input, prior.as_ref(), &target, input.lane, &decision);
        return decision;
    }

    // Specialist: vision / complex override on the same turn (no 2-turn wait),
    // even when the residency lane is still Casual.
    if input.vision_required {
        let target = if !proposed.is_empty() {
            proposed.to_string()
        } else {
            prior
                .as_ref()
                .map(|p| p.model_id.clone())
                .unwrap_or_default()
        };
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::VisionRequired),
            evidence: "vision_required",
        };
        commit_swap_specialist(input, prior.as_ref(), &target, input.lane, &decision, false);
        return decision;
    }
    if input.complex_task {
        let target = if !proposed.is_empty() {
            proposed.to_string()
        } else {
            prior
                .as_ref()
                .map(|p| p.model_id.clone())
                .unwrap_or_default()
        };
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::ComplexTask),
            evidence: "complex_task",
        };
        commit_swap_specialist(
            input,
            prior.as_ref(),
            &target,
            ResidencyLane::Reasoning,
            &decision,
            true,
        );
        return decision;
    }
    if input.coding_intent && !input.structural {
        let target = if !proposed.is_empty() {
            proposed.to_string()
        } else {
            prior
                .as_ref()
                .map(|p| p.model_id.clone())
                .unwrap_or_default()
        };
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::CodingIntent),
            evidence: "coding_intent",
        };
        commit_swap_specialist(
            input,
            prior.as_ref(),
            &target,
            ResidencyLane::Coding,
            &decision,
            true,
        );
        return decision;
    }

    let Some(prev) = prior else {
        // Cold start / first turn: adopt the proposed (or loaded casual) model.
        let target = if !proposed.is_empty() {
            proposed.to_string()
        } else {
            String::new()
        };
        let state = ResidencyState {
            model_id: target.clone(),
            lane: input.lane,
            turn_index: 1,
            turns_on_model: 1,
            pending_shift: None,
            last_activity_ms: input.now_ms,
            base_model: None,
            calm_after_specialist: 0,
        };
        if !input.conversation_id.is_empty() && !target.is_empty() {
            store_residency(input.conversation_id, state);
        }
        return ResidencyDecision {
            target_model: target,
            keep_loaded: true,
            swap_trigger: None,
            evidence: "cold_start",
        };
    };

    // Drop back to the light resident after a specialist step-up completes.
    if let Some(base) = prev.base_model.as_ref() {
        if input.lane == ResidencyLane::Casual && !input.structural && !input.coding_intent {
            let calm = prev.calm_after_specialist.saturating_add(1);
            if calm >= COMPLEX_DROP_BACK_TURNS {
                let target = base.clone();
                let decision = ResidencyDecision {
                    target_model: target.clone(),
                    keep_loaded: false,
                    swap_trigger: Some(SwapTrigger::ComplexTask),
                    evidence: EVIDENCE_COMPLEX_DROP_BACK,
                };
                commit_swap_drop_back(input, &prev, &target, &decision);
                return decision;
            }
            let mut next = prev.clone();
            if let Some(m) = input
                .resident_model
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                next.model_id = m.to_string();
            }
            next.turn_index = next.turn_index.saturating_add(1);
            next.turns_on_model = next.turns_on_model.saturating_add(1);
            next.calm_after_specialist = calm;
            next.pending_shift = None;
            next.last_activity_ms = input.now_ms;
            next.lane = ResidencyLane::Casual;
            store_residency(input.conversation_id, next.clone());
            return ResidencyDecision {
                target_model: next.model_id,
                keep_loaded: true,
                swap_trigger: None,
                evidence: "complex_calm",
            };
        }
    }

    let same_lane = prev.lane == input.lane;

    // Same lane, or a return to casual on a casual-capable resident model: keep.
    if same_lane || (input.lane == ResidencyLane::Casual && input.loaded_fits_casual) {
        let mut next = prev.clone();
        next.turn_index = next.turn_index.saturating_add(1);
        next.turns_on_model = next.turns_on_model.saturating_add(1);
        next.lane = if input.lane == ResidencyLane::Casual {
            ResidencyLane::Casual
        } else {
            next.lane
        };
        next.pending_shift = None;
        next.last_activity_ms = input.now_ms;
        if input.lane != ResidencyLane::Casual {
            next.calm_after_specialist = 0;
        }
        // A warm casual-capable model stays whatever stand-in loaded it.
        if input.loaded_fits_casual && input.lane == ResidencyLane::Casual {
            if let Some(m) = input
                .resident_model
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if next.model_id != m {
                    next.model_id = m.to_string();
                    next.turns_on_model = 1;
                }
            }
        }
        store_residency(input.conversation_id, next.clone());
        return ResidencyDecision {
            target_model: next.model_id,
            keep_loaded: true,
            swap_trigger: None,
            evidence: if same_lane {
                "same_lane"
            } else {
                "casual_hold"
            },
        };
    }

    // Lane shift toward non-casual work.
    if input.structural {
        let target = if !proposed.is_empty() {
            proposed.to_string()
        } else {
            prev.model_id.clone()
        };
        let decision = ResidencyDecision {
            target_model: target.clone(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::TaskClassSustained),
            evidence: "structural",
        };
        commit_swap(input, Some(&prev), &target, input.lane, &decision);
        return decision;
    }

    if input.keyword_only_shift {
        let count = match prev.pending_shift {
            Some((lane, n)) if lane == input.lane => n.saturating_add(1),
            _ => 1,
        };
        if count >= KEYWORD_SHIFT_TURNS {
            let target = if !proposed.is_empty() {
                proposed.to_string()
            } else {
                prev.model_id.clone()
            };
            let decision = ResidencyDecision {
                target_model: target.clone(),
                keep_loaded: false,
                swap_trigger: Some(SwapTrigger::TaskClassSustained),
                evidence: "keyword_sustained",
            };
            commit_swap(input, Some(&prev), &target, input.lane, &decision);
            return decision;
        }
        // First keyword-only shift: keep resident, record pending.
        let mut next = prev.clone();
        next.turn_index = next.turn_index.saturating_add(1);
        next.turns_on_model = next.turns_on_model.saturating_add(1);
        next.pending_shift = Some((input.lane, count));
        next.last_activity_ms = input.now_ms;
        store_residency(input.conversation_id, next.clone());
        return ResidencyDecision {
            target_model: next.model_id,
            keep_loaded: true,
            swap_trigger: None,
            evidence: "keyword_hysteresis",
        };
    }

    // Non-keyword lane change without structural (e.g. Research/Adult already
    // classified upstream): treat as sustained.
    let target = if !proposed.is_empty() {
        proposed.to_string()
    } else {
        prev.model_id.clone()
    };
    let decision = ResidencyDecision {
        target_model: target.clone(),
        keep_loaded: false,
        swap_trigger: Some(SwapTrigger::TaskClassSustained),
        evidence: "lane_change",
    };
    commit_swap(input, Some(&prev), &target, input.lane, &decision);
    decision
}

fn commit_swap(
    input: ResidencyInput<'_>,
    prior: Option<&ResidencyState>,
    target: &str,
    lane: ResidencyLane,
    decision: &ResidencyDecision,
) {
    if input.conversation_id.is_empty() {
        return;
    }
    if let (Some(from), Some(trigger)) = (prior, decision.swap_trigger) {
        if !from.model_id.is_empty() && from.model_id != target {
            note_switch(&from.model_id, target, trigger.switch_reason());
        }
    }
    let same = prior.is_some_and(|p| p.model_id == target);
    let state = ResidencyState {
        model_id: target.to_string(),
        lane,
        turn_index: prior.map(|p| p.turn_index.saturating_add(1)).unwrap_or(1),
        turns_on_model: if same {
            prior
                .map(|p| p.turns_on_model.saturating_add(1))
                .unwrap_or(1)
        } else {
            1
        },
        pending_shift: None,
        last_activity_ms: input.now_ms,
        base_model: prior.and_then(|p| p.base_model.clone()),
        calm_after_specialist: 0,
    };
    store_residency(input.conversation_id, state);
}

/// Specialist step-up: optionally remember the light resident for drop-back.
fn commit_swap_specialist(
    input: ResidencyInput<'_>,
    prior: Option<&ResidencyState>,
    target: &str,
    lane: ResidencyLane,
    decision: &ResidencyDecision,
    remember_base: bool,
) {
    if input.conversation_id.is_empty() {
        return;
    }
    if let (Some(from), Some(trigger)) = (prior, decision.swap_trigger) {
        if !from.model_id.is_empty() && from.model_id != target {
            note_switch(&from.model_id, target, trigger.switch_reason());
        }
    }
    let same = prior.is_some_and(|p| p.model_id == target);
    let base_model = if remember_base {
        prior
            .and_then(|p| {
                p.base_model
                    .clone()
                    .or_else(|| (!p.model_id.is_empty()).then(|| p.model_id.clone()))
            })
            .or_else(|| {
                input
                    .resident_model
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
    } else {
        prior.and_then(|p| p.base_model.clone())
    };
    let state = ResidencyState {
        model_id: target.to_string(),
        lane,
        turn_index: prior.map(|p| p.turn_index.saturating_add(1)).unwrap_or(1),
        turns_on_model: if same {
            prior
                .map(|p| p.turns_on_model.saturating_add(1))
                .unwrap_or(1)
        } else {
            1
        },
        pending_shift: None,
        last_activity_ms: input.now_ms,
        base_model,
        calm_after_specialist: 0,
    };
    store_residency(input.conversation_id, state);
}

fn commit_swap_drop_back(
    input: ResidencyInput<'_>,
    prior: &ResidencyState,
    target: &str,
    decision: &ResidencyDecision,
) {
    if input.conversation_id.is_empty() {
        return;
    }
    if let Some(trigger) = decision.swap_trigger {
        if !prior.model_id.is_empty() && prior.model_id != target {
            note_switch(&prior.model_id, target, trigger.switch_reason());
        }
    }
    let state = ResidencyState {
        model_id: target.to_string(),
        lane: ResidencyLane::Casual,
        turn_index: prior.turn_index.saturating_add(1),
        turns_on_model: 1,
        pending_shift: None,
        last_activity_ms: input.now_ms,
        base_model: None,
        calm_after_specialist: 0,
    };
    store_residency(input.conversation_id, state);
}

/// After Quiet Hours unloads a stepped-up specialist, restore the light
/// resident so the next casual turn reloads the same base model — not another.
pub fn quiet_hours_restore_base(conversation_id: &str, now_ms: u64) -> Option<String> {
    if conversation_id.is_empty() {
        return None;
    }
    let prev = residency(conversation_id)?;
    let Some(base) = prev.base_model.clone() else {
        return Some(prev.model_id);
    };
    let state = ResidencyState {
        model_id: base.clone(),
        lane: ResidencyLane::Casual,
        turn_index: prev.turn_index,
        turns_on_model: 1,
        pending_shift: None,
        last_activity_ms: now_ms,
        base_model: None,
        calm_after_specialist: 0,
    };
    store_residency(conversation_id, state);
    Some(base)
}

/// Restore every conversation that had a complex step-up back to its light
/// resident after a Quiet Hours idle unload.
pub fn quiet_hours_restore_all_bases(now_ms: u64) {
    let ids: Vec<String> = {
        let g = residency_map();
        g.as_ref()
            .map(|m| {
                m.iter()
                    .filter(|(_, s)| s.base_model.is_some())
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    for id in ids {
        let _ = quiet_hours_restore_base(&id, now_ms);
    }
}

thread_local! {
    static LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCK_OVERRIDE: std::cell::Cell<Option<SwapTrigger>> =
        const { std::cell::Cell::new(None) };
    static DROP_BACK_TARGET: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static LOCK_TARGET: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Arms the per-thread residency lock for the local serve path until dropped.
pub struct ResidencyLockGuard {
    prev_lock: bool,
    prev_override: Option<SwapTrigger>,
    prev_drop_back: Option<String>,
    prev_target: Option<String>,
}

impl ResidencyLockGuard {
    /// Hold the sidecar on the resident model for this request thread.
    pub fn arm(decision: &ResidencyDecision) -> Self {
        let (lock, ov, drop_back, target) = if decision.is_drop_back() {
            (
                true,
                None,
                Some(decision.target_model.clone()),
                Some(decision.target_model.clone()),
            )
        } else {
            (
                decision.locks_sidecar(),
                decision.swap_trigger.filter(|t| t.overrides_lock()),
                None,
                (decision.keep_loaded && !decision.target_model.is_empty())
                    .then(|| decision.target_model.clone()),
            )
        };
        let prev_lock = LOCK.with(|c| c.replace(lock));
        let prev_override = LOCK_OVERRIDE.with(|c| c.replace(ov));
        let prev_drop_back = DROP_BACK_TARGET.with(|c| c.replace(drop_back));
        let prev_target = LOCK_TARGET.with(|c| c.replace(target));
        Self {
            prev_lock,
            prev_override,
            prev_drop_back,
            prev_target,
        }
    }

    /// Clear any lock (background / helper work).
    pub fn clear() -> Self {
        let prev_lock = LOCK.with(|c| c.replace(false));
        let prev_override = LOCK_OVERRIDE.with(|c| c.replace(None));
        let prev_drop_back = DROP_BACK_TARGET.with(|c| c.replace(None));
        let prev_target = LOCK_TARGET.with(|c| c.replace(None));
        Self {
            prev_lock,
            prev_override,
            prev_drop_back,
            prev_target,
        }
    }
}

impl Drop for ResidencyLockGuard {
    fn drop(&mut self) {
        LOCK.with(|c| c.set(self.prev_lock));
        LOCK_OVERRIDE.with(|c| c.set(self.prev_override));
        DROP_BACK_TARGET.with(|c| c.replace(self.prev_drop_back.take()));
        LOCK_TARGET.with(|c| c.replace(self.prev_target.take()));
    }
}

/// True when this thread's local swap must keep the resident model.
pub fn residency_locked() -> bool {
    LOCK.with(std::cell::Cell::get)
}

/// Override that may break the lock this turn, when set.
pub fn residency_lock_override() -> Option<SwapTrigger> {
    LOCK_OVERRIDE.with(std::cell::Cell::get)
}

/// Base model id to reload when this turn drops back from a complex step-up.
pub fn residency_drop_back_target() -> Option<String> {
    DROP_BACK_TARGET.with(|c| c.borrow().clone())
}

/// Resident model id held (or to reload after Quiet Hours unload) for this turn.
pub fn residency_target() -> Option<String> {
    LOCK_TARGET.with(|c| c.borrow().clone())
}

/// Planner action currently armed on this thread.
pub fn residency_planner_action() -> ResidencyPlannerAction {
    if let Some(base) = residency_drop_back_target() {
        ResidencyPlannerAction::DropBack(base)
    } else if let Some(trigger) = residency_lock_override() {
        ResidencyPlannerAction::Override(trigger)
    } else if residency_locked() {
        ResidencyPlannerAction::Hold
    } else {
        ResidencyPlannerAction::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_class_changes_between_casual_and_coding_only() {
        assert!(!task_class_changed(Some(AskKind::Chat), AskKind::Chat));
        assert!(!task_class_changed(
            Some(AskKind::CodeSmall),
            AskKind::CodeMulti
        ));
        assert!(task_class_changed(Some(AskKind::Chat), AskKind::CodeSmall));
        assert!(task_class_changed(Some(AskKind::Debug), AskKind::Chat));
        assert!(task_class_changed(Some(AskKind::Chat), AskKind::Math));
        assert!(!task_class_changed(None, AskKind::Chat));
    }

    #[test]
    fn score_swaps_need_dwell() {
        assert!(!score_swap_allowed(0));
        assert!(!score_swap_allowed(1));
        assert!(score_swap_allowed(2));
        assert!(mid_conversation(1));
        assert!(!mid_conversation(0));
    }

    #[test]
    fn reason_codes_are_stable() {
        assert_eq!(SwitchReason::TaskClass.code(), "sticky:switch:task_class");
        assert_eq!(SwitchReason::UserPick.code(), "sticky:switch:user_pick");
        assert_eq!(
            SwitchReason::LeaveReasoner.code(),
            "sticky:switch:leave_reasoner"
        );
        assert_eq!(SwitchReason::Failure.code(), "sticky:switch:failure");
        assert_eq!(SwitchReason::Hardware.code(), "sticky:switch:hardware");
        assert_eq!(
            SwitchReason::Unavailable.code(),
            "sticky:switch:unavailable"
        );
        assert_eq!(
            SwitchReason::ContextOverflow.code(),
            "sticky:switch:context"
        );
    }

    #[test]
    fn note_switch_is_a_noop_when_learning_is_off() {
        // Learning not started in unit tests — must not panic or require IO.
        note_switch("gemma-4-e2b", "ministral-3-8b", SwitchReason::TaskClass);
        note_switch("", "x", SwitchReason::UserPick);
        note_switch("same", "same", SwitchReason::Failure);
    }

    #[test]
    fn each_warrant_has_a_distinct_reason_code() {
        let codes: Vec<&str> = [
            SwitchReason::TaskClass,
            SwitchReason::Failure,
            SwitchReason::ContextOverflow,
            SwitchReason::Hardware,
            SwitchReason::UserPick,
            SwitchReason::Unavailable,
            SwitchReason::LeaveReasoner,
            SwitchReason::TaskStart,
            SwitchReason::Vision,
            SwitchReason::Complex,
            SwitchReason::Coding,
        ]
        .into_iter()
        .map(SwitchReason::code)
        .collect();
        let mut uniq = codes.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), codes.len(), "{codes:?}");
    }

    #[test]
    fn coding_task_pins_hold_until_escalation() {
        let mut pins = CodingTaskPins::default();
        assert_eq!(pins.bind_planner("planner-a", false), "planner-a");
        assert_eq!(pins.bind_planner("planner-b", false), "planner-a");
        assert_eq!(pins.bind_planner("planner-rescue", true), "planner-rescue");
        assert_eq!(pins.bind_executor("exec-1", false), "exec-1");
        assert_eq!(pins.bind_executor("exec-2", false), "exec-1");
        assert_eq!(pins.bind_executor("exec-3", false), "exec-1");
        assert_eq!(pins.planner.as_deref(), Some("planner-rescue"));
        assert_eq!(pins.executor.as_deref(), Some("exec-1"));
    }

    #[test]
    fn learning_sequence_shadow_cannot_explore_mid_conversation() {
        // #3648 sequence/shadow stays off live routing; sticky no_sample covers
        // mid-conversation and casual regardless of fail-streak features.
        assert!(!crate::route::sequence::may_rewrite_live_route());
        assert!(mid_conversation(1));
        assert!(is_coding_kind(AskKind::CodeSmall));
        assert!(is_casual_kind(AskKind::Chat));
        // Mid-conversation ⇒ bandit must not sample (coding stickiness too).
        assert!(mid_conversation(2));
    }

    fn base_input<'a>(id: &'a str) -> ResidencyInput<'a> {
        ResidencyInput {
            conversation_id: id,
            now_ms: 1_000,
            resident_model: Some("gemma-light"),
            proposed_model: Some("gemma-light"),
            lane: ResidencyLane::Casual,
            structural: false,
            keyword_only_shift: false,
            real_failure: false,
            context_overflow: false,
            hardware_contention: false,
            user_pick: false,
            loaded_fits_casual: true,
            vision_required: false,
            complex_task: false,
            coding_intent: false,
        }
    }

    #[test]
    fn residency_cold_start_keeps_proposed_model() {
        clear_all_residency();
        let d = evaluate_residency(base_input("res-cold"));
        assert!(d.keep_loaded);
        assert_eq!(d.target_model, "gemma-light");
        assert!(d.swap_trigger.is_none());
        assert_eq!(d.evidence, "cold_start");
        assert_eq!(
            residency("res-cold").map(|s| s.model_id),
            Some("gemma-light".into())
        );
    }

    #[test]
    fn keyword_only_shift_needs_two_turns() {
        clear_all_residency();
        let _ = evaluate_residency(base_input("res-kw"));
        let mut second = base_input("res-kw");
        second.now_ms = 2_000;
        second.lane = ResidencyLane::Coding;
        second.keyword_only_shift = true;
        second.proposed_model = Some("coder-7b");
        let d1 = evaluate_residency(second);
        assert!(d1.keep_loaded, "first keyword shift holds");
        assert_eq!(d1.target_model, "gemma-light");
        assert_eq!(d1.evidence, "keyword_hysteresis");
        assert_eq!(
            residency("res-kw").and_then(|s| s.pending_shift),
            Some((ResidencyLane::Coding, 1))
        );

        let mut third = second;
        third.now_ms = 3_000;
        let d2 = evaluate_residency(third);
        assert!(!d2.keep_loaded);
        assert_eq!(d2.swap_trigger, Some(SwapTrigger::TaskClassSustained));
        assert_eq!(d2.evidence, "keyword_sustained");
        assert_eq!(d2.target_model, "coder-7b");
    }

    #[test]
    fn structural_coding_swaps_on_first_turn() {
        clear_all_residency();
        let _ = evaluate_residency(base_input("res-struct"));
        let mut next = base_input("res-struct");
        next.now_ms = 2_000;
        next.lane = ResidencyLane::Coding;
        next.structural = true;
        next.proposed_model = Some("coder-7b");
        let d = evaluate_residency(next);
        assert!(!d.keep_loaded);
        assert_eq!(d.swap_trigger, Some(SwapTrigger::TaskClassSustained));
        assert_eq!(d.evidence, "structural");
        assert_eq!(d.target_model, "coder-7b");
    }

    #[test]
    fn each_hard_override_has_a_unit_test_trigger() {
        let cases = [
            (SwapTrigger::RealFailure, "real_failure"),
            (SwapTrigger::ContextOverflow, "context_overflow"),
            (SwapTrigger::HardwareContention, "hardware"),
            (SwapTrigger::UserPick, "user_pick"),
        ];
        for (trigger, evidence) in cases {
            clear_all_residency();
            let _ = evaluate_residency(base_input("res-ov"));
            let mut next = base_input("res-ov");
            next.now_ms = 2_000;
            next.proposed_model = Some("other-model");
            match trigger {
                SwapTrigger::RealFailure => next.real_failure = true,
                SwapTrigger::ContextOverflow => next.context_overflow = true,
                SwapTrigger::HardwareContention => next.hardware_contention = true,
                SwapTrigger::UserPick => next.user_pick = true,
                SwapTrigger::TaskClassSustained
                | SwapTrigger::VisionRequired
                | SwapTrigger::ComplexTask
                | SwapTrigger::CodingIntent => unreachable!(),
            }
            let d = evaluate_residency(next);
            assert_eq!(d.swap_trigger, Some(trigger), "{evidence}");
            assert!(!d.keep_loaded, "{evidence}");
            assert_eq!(d.evidence, evidence);
            assert!(trigger.overrides_lock());
        }
    }

    #[test]
    fn residency_lock_guard_is_thread_local() {
        clear_all_residency();
        let d = ResidencyDecision {
            target_model: "gemma-light".into(),
            keep_loaded: true,
            swap_trigger: None,
            evidence: "same_lane",
        };
        assert!(!residency_locked());
        {
            let _g = ResidencyLockGuard::arm(&d);
            assert!(residency_locked());
            assert!(d.locks_sidecar());
        }
        assert!(!residency_locked());
        let swap = ResidencyDecision {
            target_model: "coder".into(),
            keep_loaded: false,
            swap_trigger: Some(SwapTrigger::RealFailure),
            evidence: "real_failure",
        };
        let _g = ResidencyLockGuard::arm(&swap);
        // Hard overrides keep the lock flag so plan sees the override.
        assert!(residency_locked());
        assert!(swap.locks_sidecar());
        assert_eq!(residency_lock_override(), Some(SwapTrigger::RealFailure));
    }

    #[test]
    fn last_decision_remembers_evaluate_residency() {
        clear_all_residency();
        let d = evaluate_residency(base_input("res-last"));
        assert_eq!(last_decision("res-last").as_ref(), Some(&d));
        assert!(d.keep_loaded);
        let mut next = base_input("res-last");
        next.now_ms = 2_000;
        next.real_failure = true;
        next.proposed_model = Some("other-model");
        let fail = evaluate_residency(next);
        assert_eq!(fail.swap_trigger, Some(SwapTrigger::RealFailure));
        assert_eq!(last_decision("res-last").as_ref(), Some(&fail));
    }

    #[test]
    fn every_swap_trigger_maps_to_sticky_switch_code() {
        let cases = [
            (
                SwapTrigger::TaskClassSustained,
                "sticky:switch:task_class",
                "Switched because this ask needs a different kind of model.",
            ),
            (
                SwapTrigger::RealFailure,
                "sticky:switch:failure",
                "Switched because the previous model failed or timed out.",
            ),
            (
                SwapTrigger::ContextOverflow,
                "sticky:switch:context",
                "Switched because this chat outgrew the previous model.",
            ),
            (
                SwapTrigger::HardwareContention,
                "sticky:switch:hardware",
                "Switched because this computer is busy, gaming, or low on memory.",
            ),
            (
                SwapTrigger::UserPick,
                "sticky:switch:user_pick",
                "Switched because you picked a model or retried on Frontier.",
            ),
            (
                SwapTrigger::VisionRequired,
                "sticky:switch:vision",
                "Switched because this ask has a picture the previous model can't read.",
            ),
            (
                SwapTrigger::ComplexTask,
                "sticky:switch:complex",
                "Switched because this ask needs a stronger model for multi-step work.",
            ),
            (
                SwapTrigger::CodingIntent,
                "sticky:switch:coding",
                "Switched to a coding model because this ask is a coding task.",
            ),
        ];
        for (trigger, sticky, plain) in cases {
            assert_eq!(trigger.sticky_code(), sticky, "{trigger:?}");
            assert_eq!(trigger.plain(), plain, "{trigger:?}");
            assert_eq!(trigger.switch_reason().code(), sticky);
            assert_eq!(trigger.switch_reason().plain(), plain);
            // Swap-log trigger field keeps the residency:* code from card 2.
            assert!(
                trigger.code().starts_with("residency:swap:"),
                "{}",
                trigger.code()
            );
        }
    }

    #[test]
    fn vision_required_swaps_on_first_turn_under_casual_residency() {
        clear_all_residency();
        let _ = evaluate_residency(base_input("res-vision"));
        let mut next = base_input("res-vision");
        next.now_ms = 2_000;
        next.vision_required = true;
        next.proposed_model = Some("vision-capable");
        let d = evaluate_residency(next);
        assert!(!d.keep_loaded);
        assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
        assert_eq!(d.evidence, "vision_required");
        assert_eq!(d.target_model, "vision-capable");
        assert!(SwapTrigger::VisionRequired.overrides_lock());
    }

    #[test]
    fn complex_task_steps_up_then_drops_back_without_flapping() {
        clear_all_residency();
        let _ = evaluate_residency(base_input("res-complex"));
        let mut up = base_input("res-complex");
        up.now_ms = 2_000;
        up.complex_task = true;
        up.proposed_model = Some("strong-reasoner");
        let d1 = evaluate_residency(up);
        assert_eq!(d1.swap_trigger, Some(SwapTrigger::ComplexTask));
        assert_eq!(d1.evidence, "complex_task");
        assert_eq!(
            residency("res-complex").and_then(|s| s.base_model),
            Some("gemma-light".into())
        );

        // First calm casual turn: hold specialist, no drop yet.
        let mut calm1 = base_input("res-complex");
        calm1.now_ms = 3_000;
        calm1.resident_model = Some("strong-reasoner");
        calm1.proposed_model = Some("strong-reasoner");
        let d2 = evaluate_residency(calm1);
        assert!(d2.keep_loaded);
        assert_eq!(d2.evidence, "complex_calm");
        assert_eq!(d2.target_model, "strong-reasoner");

        // Second calm turn: one drop-back to the light resident.
        let mut calm2 = calm1;
        calm2.now_ms = 4_000;
        let d3 = evaluate_residency(calm2);
        assert_eq!(d3.swap_trigger, Some(SwapTrigger::ComplexTask));
        assert_eq!(d3.evidence, "complex_drop_back");
        assert_eq!(d3.target_model, "gemma-light");
        assert!(residency("res-complex")
            .is_some_and(|s| s.base_model.is_none() && s.model_id == "gemma-light"));

        // Further casual turns stay put (no flap).
        let mut calm3 = base_input("res-complex");
        calm3.now_ms = 5_000;
        let d4 = evaluate_residency(calm3);
        assert!(d4.keep_loaded);
        assert_eq!(d4.target_model, "gemma-light");
        assert!(d4.swap_trigger.is_none());
    }

    #[test]
    fn long_casual_text_alone_never_marks_complex() {
        assert!(!complex_task_signal(
            false,
            0,
            Some(AskKind::Chat),
            false,
            0.3,
            false
        ));
        assert!(!complex_task_signal(
            false,
            1,
            Some(AskKind::Chat),
            false,
            0.9,
            false
        ));
        assert!(complex_task_signal(true, 0, None, false, 0.0, false));
        assert!(complex_task_signal(false, 3, None, false, 0.0, false));
        assert!(complex_task_signal(
            false,
            0,
            Some(AskKind::Plan),
            true,
            0.55,
            false
        ));
        assert!(!complex_task_signal(
            false,
            0,
            Some(AskKind::Plan),
            false,
            0.9,
            false
        ));
    }
}
