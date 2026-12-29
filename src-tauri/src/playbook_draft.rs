//! The one playbook draft the page is waiting for, and its Cancel. The
//! drafting itself is [`nyx_agent::brain::playbook_draft`].

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use nyx_agent::{CancelToken, ModelClient};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub name: String,
    /// The TOML the editor opens, unsaved.
    pub text: String,
    /// Why Save would refuse it as it stands.
    pub problem: Option<String>,
}

#[derive(Default)]
struct Drafts {
    live: Option<(String, CancelToken)>,
    /// A Cancel that arrived before its draft started.
    cancelled: Option<String>,
}

static DRAFTS: Mutex<Drafts> = Mutex::new(Drafts {
    live: None,
    cancelled: None,
});

fn drafts() -> MutexGuard<'static, Drafts> {
    DRAFTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running draft; dropping it frees its place.
#[derive(Debug)]
pub struct Job {
    id: String,
    cancel: CancelToken,
}

impl Job {
    pub fn cancel(&self) -> &CancelToken {
        &self.cancel
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let mut drafts = drafts();
        if drafts.live.as_ref().is_some_and(|(id, _)| *id == self.id) {
            drafts.live = None;
        }
    }
}

/// Starts request `id`. One page asks at a time, so an older draft still
/// running belongs to a page that is gone, and stops.
pub fn begin(id: &str) -> Job {
    let cancel = CancelToken::new();
    let mut drafts = drafts();
    if drafts.cancelled.as_deref() == Some(id) {
        cancel.cancel();
    }
    if let Some((_, old)) = drafts.live.replace((id.to_string(), cancel.clone())) {
        old.cancel();
    }
    Job {
        id: id.to_string(),
        cancel,
    }
}

/// Stops request `id` and no other.
pub fn cancel(id: &str) {
    let mut drafts = drafts();
    if let Some((live, token)) = &drafts.live {
        if live == id {
            token.cancel();
        }
    }
    drafts.cancelled = Some(id.to_string());
}

pub fn draft(
    config_dir: &Path,
    description: &str,
    cancel: &CancelToken,
    client: &dyn ModelClient,
) -> Result<Draft, String> {
    nyx_agent::brain::playbook_draft::draft(config_dir, description, cancel, client).map(|d| {
        Draft {
            name: d.name,
            text: d.text,
            problem: d.problem,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_stops_only_its_own_draft_even_when_it_comes_first() {
        // One test, since every draft shares the one slot.
        let first = begin("a");
        cancel("other");
        assert!(!first.cancel().is_cancelled());
        cancel("a");
        assert!(first.cancel().is_cancelled());

        let second = begin("b");
        assert!(!second.cancel().is_cancelled());
        // The first one ending leaves the second its place.
        drop(first);
        cancel("b");
        assert!(second.cancel().is_cancelled());

        cancel("late");
        assert!(begin("late").cancel().is_cancelled());

        let left_behind = begin("c");
        let newer = begin("d");
        assert!(left_behind.cancel().is_cancelled());
        assert!(!newer.cancel().is_cancelled());
    }
}
