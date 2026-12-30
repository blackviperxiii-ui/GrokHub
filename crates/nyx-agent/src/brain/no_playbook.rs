//! When a turn should answer in chat without an execution checklist.

use super::brief::{words, Brief, Intent};

/// Drop the Nyx goal appendix so playbook / checklist decisions read the ask only.
pub fn ask_without_goal_appendix(text: &str) -> &str {
    const MARKER: &str = "My goal there:";
    match text.find(MARKER) {
        Some(i) => text[..i].trim_end(),
        None => text.trim(),
    }
}

/// Nyx goal follow-up skeletons from `nyx_core::objectives::follow_up`.
pub fn is_nyx_goal_follow_up(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("Help me pick a night this week for my next ") && t.contains("My goal there:"))
        || t.starts_with("Help me pick a night this week to work on my goal:")
}

fn is_scheduling_ask(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    let ws = words(&t);
    const SCHEDULE: &[&str] = &[
        "schedule",
        "scheduling",
        "reschedule",
        "calendar",
        "reminder",
        "tonight",
        "weekend",
        "saturday",
        "sunday",
        "friday",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
    ];
    const PHRASES: &[&str] = &[
        "pick a night",
        "pick a day",
        "set a time",
        "what night",
        "which night",
        "game night",
        "this week",
    ];
    ws.iter().any(|w| SCHEDULE.contains(w)) || PHRASES.iter().any(|p| t.contains(p))
}

fn asks_for_checklist(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t.contains("checklist")
        || t.contains("todo list")
        || t.contains("to-do list")
        || t.contains("multi-step")
        || t.contains("step by step")
        || t.contains("make a plan")
        || t.contains("write a plan")
}

/// True when this turn must not seed or nudge execution playbook todos.
pub fn decide_no_playbook_todos(text: &str, brief: &Brief) -> bool {
    if asks_for_checklist(text) {
        return false;
    }
    if is_nyx_goal_follow_up(text) {
        return true;
    }
    let ask = ask_without_goal_appendix(text);
    if is_scheduling_ask(ask) {
        return true;
    }
    match brief.intent {
        Intent::Chat => true,
        Intent::Question if matches!(brief.domain.as_str(), "general" | "planning") => true,
        Intent::Task | Intent::Question if brief.domain == "planning" => true,
        _ => false,
    }
}

/// System note for chat-only turns: answer directly, no todo_write.
pub const NO_PLAYBOOK_TODOS_NOTE: &str = "Answer directly in chat. Do not call todo_write or build a multi-step checklist for this turn.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{Care, Intent};

    fn brief(intent: Intent, domain: &str) -> Brief {
        Brief {
            intent,
            care: Care::Casual,
            mood: "calm".into(),
            done: vec!["hardware read from this PC".into()],
            domain: domain.into(),
            by: "rules".into(),
            confidence: 100,
        }
    }

    #[test]
    fn follow_up_and_casual_skip_playbook_todos() {
        let wow = "Help me pick a night this week for my next World of Warcraft session. My goal there: Just vibing.";
        assert!(is_nyx_goal_follow_up(wow));
        assert!(decide_no_playbook_todos(wow, &brief(Intent::Task, "gaming")));
        assert_eq!(
            ask_without_goal_appendix(wow),
            "Help me pick a night this week for my next World of Warcraft session."
        );
        assert!(decide_no_playbook_todos("hi there", &brief(Intent::Chat, "general")));
        assert!(decide_no_playbook_todos(
            "Can we pick a night this week for a raid?",
            &brief(Intent::Question, "planning")
        ));
        assert!(decide_no_playbook_todos(
            "Can we schedule time for groceries on Thursday?",
            &brief(Intent::Question, "planning")
        ));
    }

    #[test]
    fn scheduling_follow_up_clears_brief_done_like_write_brief() {
        let wow = "Help me pick a night this week for my next World of Warcraft session. My goal there: Just vibing.";
        let mut brief = crate::brain::classify(
            &crate::brain::BriefInput {
                text: wow,
                ..Default::default()
            },
            None,
        );
        brief.done = vec!["hardware read from this PC".into()];
        assert!(decide_no_playbook_todos(wow, &brief));
        brief.done.clear();
        assert!(brief.done.is_empty());
    }

    #[test]
    fn explicit_tuning_keeps_playbook_todos() {
        assert!(!decide_no_playbook_todos(
            "Tune World of Warcraft for 120 FPS",
            &brief(Intent::Task, "gaming")
        ));
        assert!(!decide_no_playbook_todos(
            "Make a checklist to tune WoW for 120 FPS",
            &brief(Intent::Chat, "general")
        ));
    }
}
