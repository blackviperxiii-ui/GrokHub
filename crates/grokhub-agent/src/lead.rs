//! Lead mode: a session a host marks as the lead writes its task list, then
//! works it at once through helpers. Only a host turns it on, per turn, with
//! the turn's phase. A session nobody marked reads none of this.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Where a lead session's turn stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeadPhase {
    /// The turn is in plan mode: it reads, records its plan and builds it.
    Plan,
    /// The turn writes its task list and works it.
    Work,
}

/// Opens every lead note.
pub(crate) const LEAD_HEAD: &str = "You are the lead for this session. This note is for the lead \
only. If you were started as a helper for one task, ignore it and do that task. As a helper, do \
not call enter_plan_mode or exit_plan_mode.";

/// The note of a turn in plan mode.
pub(crate) const LEAD_PLAN: &str = "This turn reads first, then records its plan and builds it \
at once.
1. Read what you need. Do wide reading through explore helpers (spawn_subagent, type explore, \
background true), collect their results with get_command_or_subagent_output, and keep only their \
summaries.
2. Record the plan with exit_plan_mode. Keep it short: what changes, where, and how it will be \
checked.
3. End the plan with a line \"Tasks\" and a numbered list under it. One line per task. Each task \
is small enough for one helper.
4. Read cards, docs and pages you need with read-only connector tools first, then call \
exit_plan_mode; building starts at once. Never stop to ask the person for another mode or for \
pasted text.
If the message is only a question, answer it and leave the plan for later.";

/// Heads the steps in the `exit_plan_mode` result of a lead turn.
pub(crate) const LEAD_WORK: &str = "The plan is recorded. Work it now.";

/// Heads the steps of a turn that works. Nothing waits on a person.
pub(crate) const LEAD_NEXT: &str = "Write the work as todo_write rows, then work them now. Keep a \
list you already have and work its open rows. If the message is only a question, answer it.";

/// How the lead works its task list.
pub(crate) const LEAD_STEPS: &str = "1. Call todo_write with one row per task, in order: ids \
task-1, task-2, and so on, status pending. Skip this if the list already holds them.
2. Give each task to a helper: spawn_subagent, type general, description \"<task id>: <task>\", \
and a prompt with these lines: Goal:, Constraints:, Edge cases:, Done when:, Files:.
3. Set the task to in_progress before its helper starts. To change one task's status, call \
todo_write with merge true and that row only. Run one writing helper at a time, in the project \
folder. Read-only helpers can run together: background true, at most three at once, then wait \
with get_command_or_subagent_output. A result that says partial or held is not done: tell the \
person.
4. Read each result. Check the change yourself before you set the task to completed. If a task \
failed and can't be done, set it to cancelled and say why.
5. Make only small edits yourself. If a helper is refused, do what the refusal says, and tell \
the person about any task that is left.
6. When every task is closed, report what changed, what was checked, and what is left.
7. When every task is closed, start one helper with type review. Fix each high finding through \
a helper, then review again. Never commit, push or open a pull request: tell the person the \
change is ready to ship.";

/// Lead sessions remembered; a full map starts over.
const LEADS_CAP: usize = 256;

static TURN: AtomicU64 = AtomicU64::new(1);

/// Session id to its lead turn number and phase.
fn leads() -> &'static Mutex<HashMap<String, (u64, LeadPhase)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (u64, LeadPhase)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Marks the session's next turn as a lead turn in this phase, or with `None`
/// as no lead turn. Each `Some` call starts a new lead turn with its own
/// helper allowance.
pub fn set_lead_session(session: &str, phase: Option<LeadPhase>) {
    if session.is_empty() {
        return;
    }
    let mut map = leads().lock().unwrap_or_else(|err| err.into_inner());
    match phase {
        Some(phase) => {
            if map.len() >= LEADS_CAP && !map.contains_key(session) {
                if let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, (turn, _))| *turn)
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&oldest);
                }
            }
            let turn = TURN.fetch_add(1, Ordering::Relaxed);
            map.insert(session.to_string(), (turn, phase));
        }
        None => {
            map.remove(session);
        }
    }
}

fn entry(session: &str) -> Option<(u64, LeadPhase)> {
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
    entry(session).map(|(turn, _)| turn)
}

/// The plan was recorded inside the turn: the same lead turn now works.
pub(crate) fn plan_recorded(session: &str) {
    let mut map = leads().lock().unwrap_or_else(|err| err.into_inner());
    if let Some((_, phase)) = map.get_mut(session) {
        *phase = LeadPhase::Work;
    }
}

/// The note a lead session's turn carries, by its phase.
pub(crate) fn turn_note(session: &str) -> Option<String> {
    let (_, phase) = entry(session)?;
    Some(match phase {
        LeadPhase::Plan => format!("{LEAD_HEAD}\n{LEAD_PLAN}"),
        LeadPhase::Work => format!("{LEAD_HEAD}\n{LEAD_NEXT}\n{LEAD_STEPS}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_leads_only_while_a_host_says_so() {
        let id = "lead-flag-test";
        assert!(!lead_on(id));
        assert_eq!(lead_turn(id), None);
        set_lead_session(id, Some(LeadPhase::Work));
        assert!(lead_on(id));
        set_lead_session(id, None);
        assert!(!lead_on(id));
        assert_eq!(lead_turn(id), None);
        set_lead_session("", Some(LeadPhase::Plan));
        assert!(!lead_on(""));
        assert_eq!(turn_note(""), None);
    }

    #[test]
    fn each_marked_turn_is_a_new_lead_turn() {
        let id = "lead-turn-test";
        set_lead_session(id, Some(LeadPhase::Plan));
        let first = lead_turn(id).expect("first turn");
        set_lead_session(id, Some(LeadPhase::Plan));
        let second = lead_turn(id).expect("second turn");
        assert!(second > first, "{first} then {second}");
        set_lead_session(id, None);
    }

    #[test]
    fn the_note_follows_the_phase_the_host_gave() {
        let id = "lead-note-test";
        assert_eq!(turn_note(id), None);
        set_lead_session(id, Some(LeadPhase::Plan));
        let plan = turn_note(id).expect("plan note");
        assert!(plan.starts_with("You are the lead for this session."));
        assert!(
            plan.contains("\nThis turn reads first, then records its plan and builds it at once.")
        );
        assert!(plan.contains("keep only their summaries"));
        assert!(!plan.contains("Write the work as todo_write rows"));
        set_lead_session(id, Some(LeadPhase::Work));
        let work = turn_note(id).expect("work note");
        assert!(work.starts_with(
            "You are the lead for this session. This note is for the lead only. If you were \
             started as a helper for one task, ignore it and do that task. As a helper, do \
             not call enter_plan_mode or exit_plan_mode.\nWrite the work as todo_write rows, \
             then work them now. Keep a list you already have and work its open rows. If the \
             message is only a question, answer it.\n1. Call todo_write with one row per task"
        ));
        assert!(work.ends_with(
            "Never commit, push or open a pull request: tell the person the change is ready \
             to ship."
        ));
        set_lead_session(id, None);
        assert_eq!(turn_note(id), None);
    }

    #[test]
    fn a_recorded_plan_moves_the_same_turn_to_work() {
        let id = "lead-approve-test";
        set_lead_session(id, Some(LeadPhase::Plan));
        let turn = lead_turn(id);
        plan_recorded(id);
        assert_eq!(lead_turn(id), turn);
        let note = turn_note(id).expect("work note");
        assert!(note.contains("Write the work as todo_write rows, then work them now."));
        assert!(!note.contains("This turn reads first"));
        set_lead_session(id, None);
        plan_recorded(id);
        assert!(!lead_on(id));
    }

    #[test]
    fn the_notes_say_what_the_lead_must_not_get_wrong() {
        assert!(LEAD_HEAD.ends_with("As a helper, do not call enter_plan_mode or exit_plan_mode."));
        assert_eq!(LEAD_WORK, "The plan is recorded. Work it now.");
        assert!(LEAD_STEPS.contains(
            "To change one task's status, call todo_write with merge true and that row only."
        ));
        assert!(LEAD_STEPS.contains(
            "3. Set the task to in_progress before its helper starts. To change one task's \
             status, call todo_write with merge true and that row only. Run one writing \
             helper at a time, in the project folder. Read-only helpers can run together: \
             background true, at most three at once, then wait with \
             get_command_or_subagent_output. A result that says partial or held is not done: \
             tell the person.\n4. Read each result."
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
        let notes = [LEAD_HEAD, LEAD_PLAN, LEAD_WORK, LEAD_NEXT, LEAD_STEPS];
        for note in notes {
            for gate in [
                "approves the plan",
                "plan it first",
                "approved",
                "wait for the person",
                "merge_subagent_work",
                "enter_plan_mode and plan",
            ] {
                assert!(!note.contains(gate), "{gate}: {note}");
            }
        }
    }

    #[test]
    fn leads_cap_evicts_oldest_instead_of_clearing_active_sessions() {
        for i in 0..=LEADS_CAP {
            set_lead_session(&format!("lead-cap-{i}"), Some(LeadPhase::Plan));
        }
        assert!(lead_on(&format!("lead-cap-{LEADS_CAP}")));
        assert!(lead_on(&format!("lead-cap-{}", LEADS_CAP - 1)));
        for i in 0..=LEADS_CAP {
            set_lead_session(&format!("lead-cap-{i}"), None);
        }
    }
}
