//! Desktop wiring for [`nyx_agent::dialogue_reflect`].
//!
//! Keeps reflection strictly asynchronous and off the live reply path. Before
//! [`start`] runs (in unit tests or early boot), every hook is a safe no-op.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nyx_agent::dialogue_reflect::{
    load_store, looks_like_style_correction, record_negative_reaction, DebounceConfig,
    DialogueReflectScheduler, ReflectTrigger,
};
use nyx_agent::scratch::is_scratch;
use nyx_agent::{ModelClient, DEFAULT_MODEL};
use nyx_core::chat_meta::sentiment_of;
use nyx_core::learn::{hub, store as learn_store};

static SCHEDULER: OnceLock<DialogueReflectScheduler> = OnceLock::new();
static ACTIVE_SESSIONS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn active_sessions() -> &'static Mutex<HashSet<String>> {
    ACTIVE_SESSIONS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_paused(config_dir: &Path) -> bool {
    learn_store::paused(config_dir) || hub::paused()
}

/// Start the process-wide debounced dialogue reflection scheduler.
/// Subsequent calls are ignored.
pub fn start(config_dir: PathBuf) {
    let _ = SCHEDULER.get_or_init(|| {
        DialogueReflectScheduler::start_with_client_factory(
            config_dir,
            DebounceConfig::default(),
            |cfg| {
                let (client, label) = crate::memory::reflect_client(cfg)?;
                let model = if label == "Local AI" {
                    label.to_string()
                } else {
                    DEFAULT_MODEL.to_string()
                };
                let boxed: Box<dyn ModelClient> = Box::new(client);
                Some((boxed, model))
            },
        )
    });
}

/// Queue a debounced reflection after a live turn finishes (20 s for style
/// corrections, 90 s idle otherwise). Never blocks the reply path.
pub fn note_turn_end(config_dir: &Path, session_id: &str, user_text: &str) {
    let Some(scheduler) = SCHEDULER.get() else {
        return;
    };
    if session_id.trim().is_empty() || is_scratch(session_id) || is_paused(config_dir) {
        return;
    }
    active_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session_id.to_string());
    let trigger = if looks_like_style_correction(user_text) {
        ReflectTrigger::Correction
    } else {
        ReflectTrigger::TurnIdle
    };
    scheduler.notify(session_id, trigger);
}

/// Flush reflection asynchronously when switching away from a chat that had
/// activity in this process.
pub fn note_chat_switch(config_dir: &Path, from_session_id: &str) {
    let Some(scheduler) = SCHEDULER.get() else {
        return;
    };
    if from_session_id.trim().is_empty() || is_scratch(from_session_id) || is_paused(config_dir) {
        return;
    }
    let was_active = active_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(from_session_id);
    if !was_active {
        return;
    }
    scheduler.notify(from_session_id, ReflectTrigger::ChatSwitch);
}

/// Queue a 20 s debounced reflection after the user regenerates a reply.
#[allow(dead_code)]
pub fn note_regenerate(config_dir: &Path, session_id: &str) {
    let Some(scheduler) = SCHEDULER.get() else {
        return;
    };
    if session_id.trim().is_empty() || is_scratch(session_id) || is_paused(config_dir) {
        return;
    }
    scheduler.notify(session_id, ReflectTrigger::Regenerate);
}

/// Record a negative reaction asynchronously when active playbook rules exist.
pub fn note_negative_reaction(config_dir: &Path, emoji: &str) {
    if sentiment_of(emoji).1 >= 0 || is_paused(config_dir) {
        return;
    }
    let cfg = config_dir.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("dialogue-reflect-neg".into())
        .spawn(move || {
            if is_paused(&cfg) || load_store(&cfg).active_rules.is_empty() {
                return;
            }
            let _ = record_negative_reaction(&cfg, None, nyx_core::now_ms());
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_are_safe_noops_before_start_and_skip_scratch() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-dialogue-reflect-tauri-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Must never panic or create files when scheduler has not started.
        note_turn_end(&dir, "chat-1", "Please be more concise.");
        note_turn_end(&dir, &nyx_agent::scratch::shell_id(true, "1"), "hi");
        note_chat_switch(&dir, "chat-1");
        note_regenerate(&dir, "chat-1");
        // Positive emoji must do nothing.
        note_negative_reaction(&dir, "👍");

        assert!(!nyx_agent::dialogue_reflect::playbook_path(&dir).exists());
        assert!(!nyx_agent::dialogue_reflect::candidates_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
