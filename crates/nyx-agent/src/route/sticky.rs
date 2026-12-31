//! Router-wide model stickiness: keep the conversation (or coding task) on
//! one model by default, and switch only for warranted reasons.
//!
//! Casual stickiness from #3651 is a special case of this policy. Exploration
//! and near-tie score flips are not warrants.

use super::ask::AskKind;

/// Turns a model must serve in a conversation before a score-only swap
/// (BestFor / bandit / near-tie) is allowed. Hard warrants bypass this.
pub const MIN_DWELL_TURNS: u32 = 2;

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
        assert_eq!(SwitchReason::ContextOverflow.code(), "sticky:switch:context");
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
        // mid-conversation and coding regardless of fail-streak features.
        assert!(!crate::route::sequence::may_rewrite_live_route());
        assert!(mid_conversation(1));
        assert!(is_coding_kind(AskKind::CodeSmall));
        assert!(is_casual_kind(AskKind::Chat));
        // Mid-conversation + coding/casual ⇒ bandit must not sample.
        assert!(mid_conversation(2) || is_coding_kind(AskKind::Debug));
    }
}
