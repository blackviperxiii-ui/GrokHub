//! When a turn should answer in chat without an execution checklist.

use super::brief::{Brief, Intent, whole_phrase, words};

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

/// Arranging a time for something: "schedule a raid night", "pick a day",
/// "set a reminder", "can we play on Friday?". A weekday, "tonight" or
/// "calendar" alone is not enough, and neither is work on a calendar.
fn is_scheduling_ask(text: &str) -> bool {
    let t = text.trim().to_lowercase().replace('\u{2019}', "'");
    let ws = words(&t);
    let has = |list: &[&str]| ws.iter().any(|w| list.contains(w));
    // Making, changing or running something, or a job on a timer.
    const WORK: &[&str] = &[
        "build",
        "create",
        "implement",
        "write",
        "code",
        "script",
        "component",
        "widget",
        "feature",
        "app",
        "page",
        "ui",
        "api",
        "function",
        "button",
        "install",
        "uninstall",
        "update",
        "upgrade",
        "download",
        "delete",
        "remove",
        "clean",
        "organize",
        "organise",
        "backup",
        "backups",
        "scan",
        "job",
        "jobs",
        "cron",
        "task",
        "tasks",
        "automation",
        "automate",
        "workflow",
        "routine",
        "deploy",
        "deployment",
        "release",
        "report",
        "generate",
        "export",
        "import",
        "sync",
        "convert",
        "run",
        "restart",
        "reboot",
        "shutdown",
        "post",
        "publish",
        "send",
        "email",
        "file",
        "files",
        "folder",
        "fix",
    ];
    if has(WORK) {
        return false;
    }
    const PHRASES: &[&str] = &[
        "pick a night",
        "pick a day",
        "pick a time",
        "pick a date",
        "find a time",
        "find a night",
        "find a day",
        "set a time",
        "what night",
        "which night",
        "what day should",
        "which day should",
        "best time to",
        "when should we",
        "when can we",
        "when should i",
        "game night",
        "gaming night",
        "raid night",
        "movie night",
        "date night",
        "my calendar",
        "my schedule",
        "on the calendar",
        "to the calendar",
        "set a reminder",
        "add a reminder",
        "set reminder",
        "remind me",
    ];
    if whole_phrase(&t, PHRASES) || has(&["reschedule", "rescheduling"]) {
        return true;
    }
    // "schedule" as the verb: "schedule lunch", "help me schedule a call".
    let schedules = ws.iter().enumerate().any(|(i, w)| {
        matches!(*w, "schedule" | "scheduling")
            && (i == 0
                || matches!(
                    ws[i - 1],
                    "me" | "us"
                        | "we"
                        | "you"
                        | "i"
                        | "to"
                        | "please"
                        | "pls"
                        | "let's"
                        | "lets"
                        | "and"
                        | "help"
                ))
    });
    if schedules {
        return true;
    }
    // A plan for some time: "plan a session for Saturday", "play tonight".
    const WHEN: &[&str] = &[
        "tonight",
        "tomorrow",
        "weekend",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    const ARRANGE: &[&str] = &[
        "plan",
        "planning",
        "arrange",
        "book",
        "meet",
        "meetup",
        "hang",
        "play",
        "playing",
        "dinner",
        "lunch",
        "brunch",
        "drinks",
        "appointment",
        "reservation",
        "meeting",
        "session",
        "duo",
        "squad",
        "hangout",
        "party",
        "trip",
    ];
    (has(WHEN) || whole_phrase(&t, &["this week", "next week"])) && has(ARRANGE)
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
    if asks_for_checklist(text) || brief.intent == Intent::Repair {
        return false;
    }
    if is_nyx_goal_follow_up(text) {
        return true;
    }
    let ask = ask_without_goal_appendix(text);
    let arranges = matches!(brief.intent, Intent::Chat | Intent::Question | Intent::Task)
        && matches!(brief.domain.as_str(), "general" | "planning" | "web");
    if arranges && is_scheduling_ask(ask) {
        return true;
    }
    // An unclear ask is only a guess at chat, so it may still be real work.
    if brief.by == "default" {
        return false;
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
    fn only_real_scheduling_skips_the_checklist() {
        let skips =
            |text: &str, intent, domain| decide_no_playbook_todos(text, &brief(intent, domain));
        for text in [
            "schedule lunch with the team",
            "help me schedule a call",
            "reschedule my dentist appointment",
            "set a reminder for 5pm",
            "plan a session for Saturday",
            "book dinner tonight",
        ] {
            assert!(skips(text, Intent::Task, "general"), "{text}");
        }
        for text in [
            "add a calendar component",
            "move the reminder banner",
            "finish the invoice by Friday",
            "make the weekend theme darker",
            "schedule a backup every night",
            "sort this week's receipts",
        ] {
            assert!(!skips(text, Intent::Task, "general"), "{text}");
        }
        assert!(!skips(
            "fix the bug in the calendar component",
            Intent::Repair,
            "code"
        ));
        assert!(!skips("my calendar is broken", Intent::Repair, "general"));
        assert!(!skips("schedule lunch with the team", Intent::Task, "code"));
        let unsure = Brief {
            by: "default".into(),
            ..brief(Intent::Chat, "general")
        };
        assert!(!decide_no_playbook_todos(
            "the sidebar padding thing",
            &unsure
        ));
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
