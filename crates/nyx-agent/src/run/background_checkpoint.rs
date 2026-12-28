//! Checkpoints of background runs, taken in the agent loop so every model
//! transport saves the same progress.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::{FunctionCall, InputItem};

/// A point in a background run to save.
pub enum BackgroundCheckpoint<'a> {
    /// The model answered, whichever transport it used. Sent before its tools run.
    Step {
        text: &'a str,
        calls: &'a [FunctionCall],
    },
    /// A tool call ended.
    Output { call_id: &'a str, output: &'a str },
}

type Callback = dyn Fn(BackgroundCheckpoint<'_>) -> Result<(), String> + Send + Sync;

struct Entry {
    callback: Arc<Callback>,
    error: Mutex<Option<String>>,
}

static ENTRIES: OnceLock<Mutex<HashMap<String, Arc<Entry>>>> = OnceLock::new();

fn entries() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Entry>>> {
    ENTRIES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Removes the checkpoint callback when the background run ends.
pub struct BackgroundCheckpointGuard {
    session: String,
    entry: Arc<Entry>,
}

impl Drop for BackgroundCheckpointGuard {
    fn drop(&mut self) {
        let mut all = entries();
        if all
            .get(&self.session)
            .is_some_and(|e| Arc::ptr_eq(e, &self.entry))
        {
            all.remove(&self.session);
        }
    }
}

/// Saves the steps of the background run whose session is `session`.
pub fn bind_background_checkpoint(
    session: &str,
    callback: impl Fn(BackgroundCheckpoint<'_>) -> Result<(), String> + Send + Sync + 'static,
) -> BackgroundCheckpointGuard {
    let entry = Arc::new(Entry {
        callback: Arc::new(callback),
        error: Mutex::new(None),
    });
    entries().insert(session.to_string(), entry.clone());
    BackgroundCheckpointGuard {
        session: session.to_string(),
        entry,
    }
}

fn entry(session: &str) -> Option<Arc<Entry>> {
    ENTRIES.get()?;
    entries().get(session).cloned()
}

pub(super) fn step(
    input: &super::LoopIn<'_>,
    text: &str,
    calls: &[FunctionCall],
) -> Result<(), String> {
    if input.depth != 0 {
        return Ok(());
    }
    let Some(entry) = entry(input.conversation_id) else {
        return Ok(());
    };
    if let Some(error) = entry.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
        return Err(error);
    }
    (entry.callback)(BackgroundCheckpoint::Step { text, calls })
}

pub(super) fn output(conversation_id: &str, item: &InputItem) {
    if let InputItem::FunctionCallOutput { call_id, output } = item {
        if let Some(entry) = entry(conversation_id) {
            if let Err(e) = (entry.callback)(BackgroundCheckpoint::Output { call_id, output }) {
                entry
                    .error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert(e);
            }
        }
    }
}

pub(super) fn check(input: &super::LoopIn<'_>) -> Result<(), String> {
    if input.depth == 0 {
        if let Some(entry) = entry(input.conversation_id) {
            if let Some(error) = entry.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return Err(error);
            }
        }
    }
    Ok(())
}
