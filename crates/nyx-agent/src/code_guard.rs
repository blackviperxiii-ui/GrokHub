//! Per-session tool guards an app adds on top of the permission gate.
//!
//! The shell registers one for a project chat, so the agent's own
//! `git push` goes through the project chat push guard. A guard sees each tool
//! call after the gate and can refuse it or let it run. It loosens one
//! refusal only: a push the guard approves needs no ask in the person's
//! message.
//! Helpers (`parent/child` session ids) use their parent chat's guard.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

pub use crate::gate::Decision;

/// `(tool name, arguments, workspace)` to what the guard says, or `None`
/// when the call isn't its business.
pub type Guard = Arc<dyn Fn(&str, &str, &Path) -> Option<Decision> + Send + Sync>;

fn guards() -> &'static Mutex<HashMap<String, Guard>> {
    static MAP: OnceLock<Mutex<HashMap<String, Guard>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn chat_only_sessions() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

fn project_chats() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Marks `session` as a Chat with a project attached, or unmarks it. Its
/// general helpers then need a typed work order.
pub fn set_project_chat(session: &str, on: bool) {
    if session.is_empty() {
        return;
    }
    let mut set = project_chats().lock().unwrap_or_else(|e| e.into_inner());
    if on {
        set.insert(session.to_string());
    } else {
        set.remove(session);
    }
}

/// True when `session` (or its parent chat) is a Chat with a project attached.
pub fn is_project_chat(session: &str) -> bool {
    let set = project_chats().lock().unwrap_or_else(|e| e.into_inner());
    let mut id = session;
    loop {
        if set.contains(id) {
            return true;
        }
        let Some((parent, _)) = id.rsplit_once('/') else {
            return false;
        };
        id = parent;
    }
}

/// Gives `session` a guard, or takes it away with `None`.
pub fn set(session: &str, guard: Option<Guard>) {
    if session.is_empty() {
        return;
    }
    let mut map = guards().lock().unwrap_or_else(|e| e.into_inner());
    match guard {
        Some(guard) => {
            map.insert(session.to_string(), guard);
            drop(map);
            set_chat_only(session, false);
        }
        None => {
            map.remove(session);
        }
    }
}

/// Marks `session` (and its `parent/child` helpers) as a normal Chat session
/// isolated from coding/repo/file/shell tools and repository context.
pub fn set_chat_only(session: &str, on: bool) {
    if session.is_empty() {
        return;
    }
    let mut set = chat_only_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if on {
        set.insert(session.to_string());
    } else {
        set.remove(session);
    }
}

/// True when `session` (or its parent chat) is isolated as a normal Chat
/// session. Always false when a Code guard is bound for `session`.
pub fn is_chat_only(session: &str) -> bool {
    if session.is_empty() || is_set(session) {
        return false;
    }
    let set = chat_only_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut id = session;
    loop {
        if set.contains(id) {
            return true;
        }
        let Some((parent, _)) = id.rsplit_once('/') else {
            return false;
        };
        id = parent;
    }
}

/// The session's guard, or the nearest parent chat's.
fn find(session: &str) -> Option<Guard> {
    let map = guards().lock().unwrap_or_else(|e| e.into_inner());
    let mut id = session;
    loop {
        if let Some(guard) = map.get(id) {
            return Some(Arc::clone(guard));
        }
        id = id.rsplit_once('/')?.0;
    }
}

/// True when `session` (or its parent chat) has a guard.
pub fn is_set(session: &str) -> bool {
    !session.is_empty() && find(session).is_some()
}

type Later = Vec<Box<dyn FnOnce()>>;

thread_local! {
    /// What a guard wants done once the call it is judging may run.
    static LATER: RefCell<Option<Later>> = const { RefCell::new(None) };
}

/// Does `act` once the call the guard is judging may run, and never when
/// the gate refuses it. Outside [`apply`] it is done now.
pub fn when_allowed(act: impl FnOnce() + 'static) {
    let now = LATER.with(|slot| match slot.borrow_mut().as_mut() {
        Some(later) => {
            later.push(Box::new(act));
            None
        }
        None => Some(act),
    });
    if let Some(act) = now {
        act();
    }
}

/// Whether `why` only says the person did not ask to ship, and nothing in
/// the command but its plain `git push` calls needs that ask.
fn only_pushes(why: &str, name: &str, arguments: &str) -> bool {
    use crate::harness::{decide, GateOutcome, HardClass, Step};
    if !matches!(name, "run_terminal_command" | "monitor")
        || !crate::harness::is_missing_consent(why)
        || !why.starts_with(&format!("hard-class {}:", HardClass::Ship.as_str()))
    {
        return false;
    }
    let Ok(mut args) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return false;
    };
    let Some(command) = args.get("command").and_then(|c| c.as_str()) else {
        return false;
    };
    let Some(segments) = crate::perm::analyze(command).segments else {
        return false;
    };
    let is_push =
        |words: &[String]| matches!(words, [git, push, ..] if git == "git" && push == "push");
    if !segments.iter().any(|seg| is_push(&seg.words)) {
        return false;
    }
    let rest: Vec<&str> = segments
        .iter()
        .map(|seg| {
            if is_push(&seg.words) {
                "git status"
            } else {
                seg.command.as_str()
            }
        })
        .collect();
    args["command"] = rest.join(" ; ").into();
    let rest = args.to_string();
    !matches!(
        decide(Step::Tool {
            name,
            arguments: &rest
        }),
        GateOutcome::Refuse { .. }
    )
}

/// The gate's `base`, after the session's guard.
pub fn apply(
    session: &str,
    name: &str,
    arguments: &str,
    workspace: &Path,
    _policy: Option<&crate::perm::Policy>,
    base: Decision,
) -> Decision {
    let Some(guard) = find(session) else {
        return base;
    };
    let outer = LATER.with(|slot| slot.borrow_mut().replace(Vec::new()));
    let said = guard(name, arguments, workspace);
    let later = LATER
        .with(|slot| std::mem::replace(&mut *slot.borrow_mut(), outer))
        .unwrap_or_default();
    let Some(said) = said else {
        return base;
    };
    let decided = match (said, base) {
        (Decision::Refuse(why), _) => Decision::Refuse(why),
        (Decision::Run, Decision::Refuse(why)) if only_pushes(&why, name, arguments) => {
            Decision::Run
        }
        (Decision::Run, base) => base,
    };
    if decided == Decision::Run {
        later.into_iter().for_each(|act| act());
    }
    decided
}

#[cfg(test)]
#[path = "code_guard_tests.rs"]
mod tests;
