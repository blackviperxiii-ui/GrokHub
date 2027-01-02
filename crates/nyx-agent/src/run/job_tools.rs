//! Per-session [`ToolSet`] bindings for background and coding turns.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::tools::{self, ToolSet};

/// Per-session [`ToolSet`] for background / unattended runs (SP2).
///
/// Callers bind before `run_loop` / `NativeEngine::prompt`; `None` on a session
/// keeps today's full `schemas_for` / `dispatch` behavior. Stored here so app
/// callers do not need a `LoopIn` field (that would force edits across eval and
/// chat engine construction sites owned by other cards).
static JOB_TOOL_SETS: OnceLock<Mutex<HashMap<String, ToolSet>>> = OnceLock::new();

fn job_tool_sets() -> &'static Mutex<HashMap<String, ToolSet>> {
    JOB_TOOL_SETS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII token from [`bind_job_tool_set`]. Dropping it does **not** clear the
/// bind: a `background: true` `spawn_subagent` child (`parent/id`) can outlive
/// the parent `run_loop`, and removing the parent entry would fail open to the
/// full tool list. Overwrite with a later bind on the same session id, or call
/// [`clear_job_tool_set`].
pub struct JobToolSetGuard {
    session: String,
}

impl Drop for JobToolSetGuard {
    fn drop(&mut self) {
        let _ = &self.session;
    }
}

/// Bind `set` for `session`. Overwrites a prior bind. Survives the returned
/// guard so detached subagents keep the allowlist. Clears any previously
/// materialized `session/…` descendants so a tighter rebind wins on next lookup.
pub fn bind_job_tool_set(session: impl Into<String>, set: ToolSet) -> JobToolSetGuard {
    let session = session.into();
    if let Ok(mut map) = job_tool_sets().lock() {
        let prefix = format!("{session}/");
        map.retain(|key, _| !key.starts_with(&prefix));
        map.insert(session.clone(), set);
    }
    JobToolSetGuard { session }
}

/// Binds `names` for `session`, kept inside the set its nearest bound
/// ancestor already has, so a child's own list never widens a job's.
pub(crate) fn bind_narrower_tool_set(session: &str, names: &[String]) {
    let inherited = bound_job_tool_set(session);
    let kept = names
        .iter()
        .filter(|name| inherited.as_ref().is_none_or(|set| set.allows(name)));
    let _ = bind_job_tool_set(session, ToolSet::only(kept.cloned()));
}

/// Remove a session's job [`ToolSet`] (tests / explicit teardown).
pub fn clear_job_tool_set(session: &str) {
    if let Ok(mut map) = job_tool_sets().lock() {
        map.remove(session);
    }
}

/// Whether `session` (or an ancestor it inherits from) runs under a job
/// [`ToolSet`]. Read-only, unlike [`bound_job_tool_set`].
pub(crate) fn has_job_tool_set(session: &str) -> bool {
    let Ok(map) = job_tool_sets().lock() else {
        return false;
    };
    let mut rest = session;
    loop {
        if map.contains_key(rest) {
            return true;
        }
        match rest.rsplit_once('/') {
            Some((parent, _)) => rest = parent,
            None => return false,
        }
    }
}

/// Job allowlist, or the fixed coding set for a local coding turn that
/// can't load tools. Other local coding turns run under the session's own
/// gate, as an online turn does.
pub(super) fn turn_tool_set(session: &str, model: &str) -> Option<ToolSet> {
    if let Some(set) = bound_job_tool_set(session) {
        return Some(set);
    }
    let brief = crate::checkpoint::turn_brief(session);
    if tools::coding::wants(session, model, brief.as_ref()) && !tools::coding::opens(session, model)
    {
        return Some(tools::coding::tool_set_for_session(session));
    }
    None
}

pub(super) fn bound_job_tool_set(session: &str) -> Option<ToolSet> {
    let Ok(mut map) = job_tool_sets().lock() else {
        return None;
    };
    if let Some(set) = map.get(session) {
        return Some(set.clone());
    }
    // Child sessions are `parent/id` (nested `parent/id/id2`). Inherit the
    // nearest bound ancestor so spawn_subagent keeps the job allowlist.
    // Materialize onto the child so a later parent clear still leaves the set.
    let mut rest = session;
    while let Some((parent, _)) = rest.rsplit_once('/') {
        if let Some(set) = map.get(parent).cloned() {
            map.insert(session.to_string(), set.clone());
            return Some(set);
        }
        rest = parent;
    }
    None
}
