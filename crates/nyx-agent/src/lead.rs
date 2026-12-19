//! Lead mode: a session a host marks as the lead writes its task list, then
//! works it at once through helpers, reading what it needs in the same turn.
//! Only a host turns it on, per turn. A session nobody marked reads none of
//! this.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Opens every lead note.
pub(crate) const LEAD_HEAD: &str = "You are the lead for this session. This note is for the lead \
only. If you were started as a helper for one task, ignore it and do that task.";

/// Heads the steps of a lead turn: it reads what it needs and works its rows
/// in the same turn. Nothing waits on a person.
pub(crate) const LEAD_NEXT: &str = "Write the work as todo_write rows, then work them now. Keep a \
list you already have and work its open rows. Read what you need in this same turn: do wide \
reading through explore helpers (spawn_subagent, type explore, background true), collect their \
results with get_command_or_subagent_output, and keep only their summaries. Read cards, docs and \
pages you need with read-only connector tools. Never stop to ask the person for another mode or \
for pasted text. If the message is only a question, answer it.";

/// How the lead works its task list.
pub(crate) const LEAD_STEPS: &str = "1. Call todo_write with one row per task, in order: ids \
task-1, task-2, and so on, status pending. Skip this if the list already holds them.
2. Give each task to a helper: spawn_subagent, type general, description \"<task id>: <task>\", \
and a prompt with these lines: Goal:, Constraints:, Edge cases:, Done when:, Files:.
3. Set the task to in_progress before its helper starts. To change one task's status, call \
todo_write with merge true and that row only. Run one writing helper at a time, in the project \
folder. Read-only helpers can run together: background true, at most four at once, then wait \
with get_command_or_subagent_output. A result that says partial or held is not done: tell the \
person.
4. Read each result. Check the change yourself before you set the task to completed. If a task \
failed and can't be done, set it to cancelled and say why.
5. Make only small edits yourself, and answer a quick question yourself. Give each independent \
task its own helper, and put steps that change the same files in one helper. To follow up on a \
finished helper's work, give the new helper a work_order whose continue is that helper's \
task_id. If a helper is refused, do what the refusal says, and tell the person about any task \
that is left.
6. When every task is closed, report what changed, what was checked, and what is left.
7. When every task is closed, start one helper with type review. Fix each high finding through \
a helper, then review again. Never commit, push or open a pull request: tell the person the \
change is ready to ship.";

/// Lead sessions remembered; a full map starts over.
const LEADS_CAP: usize = 256;

static TURN: AtomicU64 = AtomicU64::new(1);

/// Session id to its lead turn number.
fn leads() -> &'static Mutex<HashMap<String, u64>> {
    static MAP: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Marks the session's next turn as a lead turn, or with `false` as no lead
/// turn. Each `true` call starts a new lead turn with its own helper
/// allowance.
pub fn set_lead_session(session: &str, lead: bool) {
    if session.is_empty() {
        return;
    }
    let mut map = leads().lock().unwrap_or_else(|err| err.into_inner());
    if lead {
        if map.len() >= LEADS_CAP && !map.contains_key(session) {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, turn)| **turn)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        let turn = TURN.fetch_add(1, Ordering::Relaxed);
        map.insert(session.to_string(), turn);
    } else {
        map.remove(session);
    }
}

fn entry(session: &str) -> Option<u64> {
    leads()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(session)
        .copied()
}

pub fn lead_on(session: &str) -> bool {
    entry(session).is_some()
}

/// The host's count of the session's lead turn.
pub(crate) fn lead_turn(session: &str) -> Option<u64> {
    entry(session)
}

/// The note a lead session's turn carries.
pub(crate) fn turn_note(session: &str) -> Option<String> {
    entry(session)?;
    Some(note())
}

/// The lead note itself, for a turn that leads without a host's mark
/// (`crate::route::orchestration`).
pub(crate) fn note() -> String {
    format!("{LEAD_HEAD}\n{LEAD_NEXT}\n{LEAD_STEPS}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_leads_only_while_a_host_says_so() {
        let id = "lead-flag-test";
        assert!(!lead_on(id));
        assert_eq!(lead_turn(id), None);
        set_lead_session(id, true);
        assert!(lead_on(id));
        set_lead_session(id, false);
        assert!(!lead_on(id));
        assert_eq!(lead_turn(id), None);
        set_lead_session("", true);
        assert!(!lead_on(""));
        assert_eq!(turn_note(""), None);
    }

    #[test]
    fn each_marked_turn_is_a_new_lead_turn() {
        let id = "lead-turn-test";
        set_lead_session(id, true);
        let first = lead_turn(id).expect("first turn");
        set_lead_session(id, true);
        let second = lead_turn(id).expect("second turn");
        assert!(second > first, "{first} then {second}");
        set_lead_session(id, false);
    }

    /// One note for every lead turn: it reads what it needs and works its
    /// rows in the same turn.
    #[test]
    fn the_note_reads_and_works_in_one_turn() {
        let id = "lead-note-test";
        assert_eq!(turn_note(id), None);
        set_lead_session(id, true);
        let note = turn_note(id).expect("lead note");
        assert!(note.starts_with(
            "You are the lead for this session. This note is for the lead only. If you were \
             started as a helper for one task, ignore it and do that task.\nWrite the work \
             as todo_write rows, then work them now. Keep a list you already have and work \
             its open rows. Read what you need in this same turn: do wide reading through \
             explore helpers (spawn_subagent, type explore, background true), collect their \
             results with get_command_or_subagent_output, and keep only their summaries."
        ));
        assert!(note.contains(
            "Never stop to ask the person for another mode or for pasted text. If the message \
             is only a question, answer it.\n1. Call todo_write with one row per task"
        ));
        assert!(note.ends_with(
            "Never commit, push or open a pull request: tell the person the change is ready \
             to ship."
        ));
        assert!(!note.contains("This turn reads first"));
        set_lead_session(id, false);
        assert_eq!(turn_note(id), None);
    }

    /// A lead turn reads and works its rows in the same turn: its own note
    /// already holds the steps, and nothing records a plan to move it on.
    #[test]
    fn a_reading_turn_works_its_rows_in_the_same_turn() {
        let id = "lead-approve-test";
        set_lead_session(id, true);
        let turn = lead_turn(id);
        let note = turn_note(id).expect("lead note");
        assert!(note.contains(
            "Write the work as todo_write rows, then work them now. Keep a list you already \
             have and work its open rows. Read what you need in this same turn"
        ));
        assert!(note.contains(
            "\n1. Call todo_write with one row per task, in order: ids task-1, task-2, and so \
             on, status pending."
        ));
        assert_eq!(lead_turn(id), turn);
        assert_eq!(turn_note(id).as_deref(), Some(note.as_str()));
        set_lead_session(id, false);
        assert!(!lead_on(id));
    }

    #[test]
    fn the_notes_say_what_the_lead_must_not_get_wrong() {
        assert!(LEAD_HEAD.ends_with("ignore it and do that task."));
        for note in [LEAD_HEAD, LEAD_NEXT, LEAD_STEPS] {
            assert!(!note.contains("exit_plan_mode"), "{note}");
            assert!(!note.contains("enter_plan_mode"), "{note}");
        }
        assert!(LEAD_STEPS.contains(
            "To change one task's status, call todo_write with merge true and that row only."
        ));
        assert!(LEAD_STEPS.contains(
            "3. Set the task to in_progress before its helper starts. To change one task's \
             status, call todo_write with merge true and that row only. Run one writing \
             helper at a time, in the project folder. Read-only helpers can run together: \
             background true, at most four at once, then wait with \
             get_command_or_subagent_output. A result that says partial or held is not done: \
             tell the person.\n4. Read each result."
        ));
        assert!(LEAD_STEPS.contains(
            "\n5. Make only small edits yourself, and answer a quick question yourself. Give \
             each independent task its own helper, and put steps that change the same files \
             in one helper. To follow up on a finished helper's work, give the new helper a \
             work_order whose continue is that helper's task_id. If a helper is refused, do \
             what the refusal says, and tell the person about any task that is left.\n6."
        ));
        assert!(LEAD_STEPS.ends_with(
            "\n6. When every task is closed, report what changed, what was checked, and what \
             is left.\n7. When every task is closed, start one helper with type review. Fix \
             each high finding through a helper, then review again. Never commit, push or \
             open a pull request: tell the person the change is ready to ship."
        ));
    }

    /// No lead note waits on a person: nothing asks for an approval, a plan
    /// first, a merge or the person's go.
    #[test]
    fn no_lead_note_waits_on_a_person() {
        let notes = [LEAD_HEAD, LEAD_NEXT, LEAD_STEPS];
        for note in notes {
            for gate in [
                "approves the plan",
                "plan it first",
                "approved",
                "wait for the person",
                "merge_subagent_work",
                "enter_plan_mode and plan",
                "exit_plan_mode",
                "enter_plan_mode",
                "records its plan",
            ] {
                assert!(!note.contains(gate), "{gate}: {note}");
            }
        }
    }

    #[test]
    fn leads_cap_evicts_oldest_instead_of_clearing_active_sessions() {
        for i in 0..=LEADS_CAP {
            set_lead_session(&format!("lead-cap-{i}"), true);
        }
        assert!(lead_on(&format!("lead-cap-{LEADS_CAP}")));
        assert!(lead_on(&format!("lead-cap-{}", LEADS_CAP - 1)));
        for i in 0..=LEADS_CAP {
            set_lead_session(&format!("lead-cap-{i}"), false);
        }
    }
}
