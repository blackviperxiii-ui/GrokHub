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
fn attaching_or_detaching_drops_a_folder_bound_mid_turn() {
    let (config, work, bound) = (temp("live-cfg"), temp("live-work"), temp("live-bound"));
    let state = state_at(&config);
    let id = "chat-project-cmd-live";
    nyx_agent::set_live_project_folder_for_test(id, &bound);
    assert_eq!(nyx_agent::live_project_folder(id), Some(bound.clone()));

    attach_folder(&state, id, &work).expect("attaches");
    assert_eq!(nyx_agent::live_project_folder(id), None);

    nyx_agent::set_live_project_folder_for_test(id, &bound);
    let running = worker(&state, id, true);
    assert_eq!(detach_folder(&state, id).unwrap_err(), REPLY_RUNNING);
    assert_eq!(nyx_agent::live_project_folder(id), Some(bound));

    running.mark_busy(false);
    detach_folder(&state, id).expect("detaches");
    assert_eq!(nyx_agent::live_project_folder(id), None);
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
fn list_project_files_filters_ranks_and_skips_ignored_dirs() {
    let dir = temp("files-walk");
    std::fs::create_dir_all(dir.join("src/features")).unwrap();
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(dir.join("target/debug")).unwrap();
    std::fs::write(dir.join("README.md"), "# hi").unwrap();
    std::fs::write(dir.join("src/App.tsx"), "").unwrap();
    std::fs::write(dir.join("src/features/appHelpers.ts"), "").unwrap();
    std::fs::write(dir.join("node_modules/pkg/index.js"), "").unwrap();
    std::fs::write(dir.join("target/debug/bin"), "").unwrap();

    let all = list_project_files(&dir, "");
    assert_eq!(
        all,
        vec![
            "README.md".to_string(),
            "src/App.tsx".to_string(),
            "src/features/appHelpers.ts".to_string(),
        ]
    );

    let filtered = list_project_files(&dir, "app");
    assert_eq!(
        filtered,
        vec![
            "src/App.tsx".to_string(),
            "src/features/appHelpers.ts".to_string(),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_project_files_respects_gitignore_in_git_repo() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = temp("files-git");
    let run = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .unwrap()
                .success(),
            "git {args:?}"
        );
    };
    run(&["init", "-q"]);
    std::fs::write(dir.join(".gitignore"), "ignored.log\n").unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(dir.join("ignored.log"), "secret").unwrap();

    let got = list_project_files(&dir, "");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(got.contains(&"src/main.rs".to_string()), "{got:?}");
    assert!(!got.iter().any(|p| p.contains("ignored.log")), "{got:?}");
}
