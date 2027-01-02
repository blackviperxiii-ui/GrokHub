//! When a coding turn is done. A turn the person started in a project chat
//! ends on evidence alone: each change was checked and the todos the model
//! wrote are closed. It owes no generic done list and no findings card.
//! Board cards, workflows and runs the app started keep the general rules.

use std::path::Path;
use std::sync::Mutex;

use nyx_core::wire::{PlanOrigin, PlanTrigger};

use crate::lru_map::LruMap;
use crate::plan_run::PlanRunCtx;

/// Per chat: whether its current turn ends on evidence alone.
static TURNS: Mutex<LruMap<bool>> = Mutex::new(LruMap::new(super::BRIEFS_CAP));

/// Decides for the turn `ask` starts in `session` and remembers it for
/// [`super::Fresh::for_conversation`]. `resumes` marks a line that only
/// picks earlier work back up, which keeps that work's rules.
pub(crate) fn begin_turn(
    session: &str,
    plan: &PlanRunCtx,
    config_dir: &Path,
    ask: &str,
    resumes: bool,
) -> bool {
    if session.is_empty() {
        return false;
    }
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let kept = resumes && turns.get(session) == Some(&false);
    let on = !kept
        && crate::code_guard::is_project_chat(session)
        && by_user(plan)
        && !names_card_work(ask)
        && crate::session_tools::match_workflow(config_dir, ask)
            .is_none_or(|w| matches!(w.id.as_str(), "default" | "code-change"));
    if crate::code_guard::is_project_chat(session) {
        turns.insert(session, on);
    } else {
        turns.remove(session);
    }
    on
}

/// Whether `session`'s current turn ends on evidence alone.
pub(crate) fn on_evidence(session: &str) -> bool {
    TURNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .copied()
        .unwrap_or(false)
}

fn by_user(plan: &PlanRunCtx) -> bool {
    plan.origin == PlanOrigin::User
        && plan.board_card_id.is_none()
        && !matches!(
            plan.trigger,
            Some(PlanTrigger::Workflow | PlanTrigger::Migration)
        )
}

/// "work the card", "pick up the next card", "the card on my board".
fn names_card_work(ask: &str) -> bool {
    const VERBS: &[&str] = &[
        "work",
        "working",
        "take",
        "grab",
        "tackle",
        "build",
        "implement",
        "finish",
        "complete",
        "start",
        "handle",
        "do",
        "pick",
        "claim",
    ];
    const NOT_WORK: &[&str] = &[
        "sd", "credit", "debit", "gift", "graphics", "video", "sound", "network", "capture",
        "memory", "sim", "id", "trading", "playing", "flash",
    ];
    const BOARDS: &[&str] = &["board", "workboard", "kanban", "notion", "trello"];
    let low = ask.to_lowercase();
    let ws: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    ws.iter().enumerate().any(|(i, w)| {
        matches!(*w, "card" | "cards")
            && !(i > 0 && NOT_WORK.contains(&ws[i - 1]))
            && (ws.iter().any(|w| BOARDS.contains(w))
                || ws[i.saturating_sub(6)..i].iter().any(|w| VERBS.contains(w)))
    })
}

/// `git add` and `git commit` record work already done.
pub(super) fn bookkeeping(cmd: &super::Command) -> bool {
    cmd.program == "git" && matches!(cmd.sub.as_deref(), Some("add" | "commit"))
}
