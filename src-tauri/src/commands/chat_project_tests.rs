use super::*;
use crate::agent::Session;
use crate::web_command_tests::state_at;
use nyx_agent::code_guard;
use std::path::PathBuf;
use std::sync::Arc;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chat-project-cmd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Puts a worker for `id` in the app's chats, with a reply running or not.
fn worker(state: &ShellState, id: &str, running: bool) -> Arc<Session> {
    let session = Arc::new(Session::spawn(id, state.config_dir.clone()));
    session.mark_busy(running);
    state
        .chats
        .lock()
        .unwrap()
        .insert(id.to_string(), Arc::clone(&session));
    session
}

#[test]
fn attaching_binds_the_chat_and_detaching_frees_it() {
    let (config, work) = (temp("round-cfg"), temp("round-work"));
    let state = state_at(&config);
    let id = "chat-project-cmd-round";
    worker(&state, id, false);

    let shown = attach_folder(&state, id, &work).expect("attaches");
    let folder = work.canonicalize().unwrap();
    assert_eq!(shown.path, folder.to_string_lossy());
    assert_eq!(chat::folder(&config, id), Some(folder));
    assert!(code_guard::is_set(id));
    assert!(!code_guard::is_chat_only(id));
    // The idle worker is dropped so the next message starts with the folder.
    assert!(!state.chats.lock().unwrap().contains_key(id));

    detach_folder(&state, id).expect("detaches");
    assert_eq!(chat::folder(&config, id), None);
    assert!(!code_guard::is_set(id));
    assert!(code_guard::is_chat_only(id));
}

#[test]
fn a_running_reply_keeps_its_project() {
    let (config, work, other) = (temp("busy-cfg"), temp("busy-work"), temp("busy-other"));
    let state = state_at(&config);
    let id = "chat-project-cmd-busy";
    attach_folder(&state, id, &work).expect("attaches while idle");
    let running = worker(&state, id, true);

    assert_eq!(
        attach_folder(&state, id, &other).unwrap_err(),
        REPLY_RUNNING
    );
    assert_eq!(detach_folder(&state, id).unwrap_err(), REPLY_RUNNING);
    assert_eq!(
        chat::folder(&config, id),
        Some(work.canonicalize().unwrap())
    );
    assert!(code_guard::is_set(id));
    // The reply is neither cancelled nor taken out of the chats.
    assert!(running.busy());
    assert!(state.chats.lock().unwrap().contains_key(id));

    running.mark_busy(false);
    detach_folder(&state, id).expect("detaches once the reply ends");
    assert_eq!(chat::folder(&config, id), None);
}

#[test]
fn a_code_tab_session_keeps_its_own_folder() {
    let (config, work) = (temp("code-cfg"), temp("code-work"));
    let state = state_at(&config);
    let id = "chat-project-cmd-code";
    state.code_sessions.bind(id, &work);

    assert_eq!(
        attach_folder(&state, id, &work).unwrap_err(),
        CODE_TAB_SESSION
    );
    assert_eq!(detach_folder(&state, id).unwrap_err(), CODE_TAB_SESSION);
    assert_eq!(chat::folder(&config, id), None);
}
