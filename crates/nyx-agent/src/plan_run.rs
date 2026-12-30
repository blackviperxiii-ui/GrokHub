//! Per-run plan provenance for Chat/Workboard plans.
//!
//! Distinct from [`crate::web_origin::RunOrigin`] (window vs browser) and
//! [`crate::session::TurnOrigin`] (model/route on a transcript turn).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use nyx_core::wire::{PlanOrigin, PlanTrigger};

/// Who started this root run and which run id owns its plan writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRunCtx {
    pub origin: PlanOrigin,
    pub trigger: Option<PlanTrigger>,
    pub run_id: String,
    /// Existing Workboard card this run was started for, when any.
    pub board_card_id: Option<String>,
    /// Skip execution playbook checklists on scheduling / chat-only turns.
    pub no_playbook_todos: bool,
}

impl Default for PlanRunCtx {
    fn default() -> Self {
        // Callers that omit origin are treated as Nyx / unattended.
        Self {
            origin: PlanOrigin::Nyx,
            trigger: Some(PlanTrigger::Background),
            run_id: String::new(),
            board_card_id: None,
            no_playbook_todos: false,
        }
    }
}

impl PlanRunCtx {
    pub fn user(trigger: PlanTrigger) -> Self {
        Self {
            origin: PlanOrigin::User,
            trigger: Some(trigger),
            run_id: nyx_core::uid("run"),
            board_card_id: None,
            no_playbook_todos: false,
        }
    }

    pub fn nyx(trigger: PlanTrigger) -> Self {
        Self {
            origin: PlanOrigin::Nyx,
            trigger: Some(trigger),
            run_id: nyx_core::uid("run"),
            board_card_id: None,
            no_playbook_todos: false,
        }
    }

    pub fn with_run_id(mut self, run_id: impl Into<String>) -> Self {
        self.run_id = run_id.into();
        self
    }

    pub fn with_board_card(mut self, card_id: impl Into<String>) -> Self {
        let id = card_id.into();
        if !id.is_empty() {
            self.board_card_id = Some(id);
        }
        self
    }

    pub fn ensure_run_id(&mut self) {
        if self.run_id.trim().is_empty() {
            self.run_id = nyx_core::uid("run");
        }
    }
}

fn registry() -> &'static Mutex<HashMap<String, PlanRunCtx>> {
    static MAP: OnceLock<Mutex<HashMap<String, PlanRunCtx>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Bind plan provenance for `session` for the duration of a root run.
pub fn begin_run(session: &str, mut ctx: PlanRunCtx) {
    if session.is_empty() {
        return;
    }
    ctx.ensure_run_id();
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session.to_string(), ctx);
}

/// Drop the bound run context when the root run ends.
pub fn end_run(session: &str) {
    if session.is_empty() {
        return;
    }
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session);
}

/// Current run context for `session`, if a root run bound one.
pub fn current(session: &str) -> Option<PlanRunCtx> {
    if session.is_empty() {
        return None;
    }
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
}

/// Inherit the parent's origin and root run id for a subagent session.
pub fn inherit_for_child(parent_session: &str, child_session: &str) {
    let Some(parent) = current(parent_session) else {
        return;
    };
    begin_run(child_session, parent);
}

/// Mark the current run as chat-only / scheduling (no execution playbook todos).
pub fn set_no_playbook_todos(session: &str, value: bool) {
    if session.is_empty() {
        return;
    }
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ctx) = map.get_mut(session) {
        ctx.no_playbook_todos = value;
    }
}

pub fn no_playbook_todos(session: &str) -> bool {
    current(session).is_some_and(|c| c.no_playbook_todos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_end_and_inherit() {
        let parent = "plan-run-parent";
        let child = "plan-run-child";
        end_run(parent);
        end_run(child);
        let ctx = PlanRunCtx::user(PlanTrigger::Composer);
        let run_id = ctx.run_id.clone();
        begin_run(parent, ctx);
        assert_eq!(current(parent).unwrap().origin, PlanOrigin::User);
        assert_eq!(current(parent).unwrap().run_id, run_id);
        inherit_for_child(parent, child);
        assert_eq!(current(child).unwrap().run_id, run_id);
        assert_eq!(current(child).unwrap().origin, PlanOrigin::User);
        end_run(parent);
        end_run(child);
        assert!(current(parent).is_none());
    }

    #[test]
    fn missing_caller_defaults_to_nyx() {
        let ctx = PlanRunCtx::default();
        assert_eq!(ctx.origin, PlanOrigin::Nyx);
        assert_eq!(ctx.trigger, Some(PlanTrigger::Background));
    }
}
