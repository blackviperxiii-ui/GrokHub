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

/// The app with `global` as its own folder and a chat attached to `own`.
fn project_chat(tag: &str, id: &str) -> (ShellState, PathBuf, PathBuf) {
    let root = temp(tag).canonicalize().unwrap();
    let (config, own, global) = (root.join("cfg"), root.join("own"), root.join("global"));
    for dir in [&config, &own, &global] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let state = state_at(&config);
    crate::change_settings(&state, |now| {
        Ok(crate::ShellSettings {
            workspace: global.to_string_lossy().into_owned(),
            ..now
        })
    })
    .unwrap();
    attach_folder(&state, id, &own).expect("attaches");
    (state, own, global)
}

fn slash_in(state: &ShellState, id: &str, line: &str) -> Result<String, String> {
    match crate::run_slash_line(state, line, false, Some(id), None, None)? {
        crate::slash::Effect::Notice { text } => Ok(text),
        crate::slash::Effect::Mode { text, .. } => Ok(text.unwrap_or_default()),
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn recall_and_forget_act_on_the_chats_own_folder() {
    let id = "shell-slash-scope-memory";
    let (state, own, global) = project_chat("scope-memory", id);
    let _config = nyx_agent::perm::ConfigGuard::set(&state.config_dir);
    assert_eq!(
        slash_in(&state, id, "/remember the staging port is 8081"),
        Ok("Remembered in workspace MEMORY.md".into())
    );
    let found = slash_in(&state, id, "/recall staging").unwrap();
    assert!(found.contains("the staging port is 8081"), "{found}");

    crate::memory::add(&global, "the staging port is 8081", false).unwrap();
    assert_eq!(
        slash_in(&state, id, "/forget --yes staging"),
        Ok("Forgot staging: 0 notes in the memory repo, 1 line in the project MEMORY.md".into())
    );
    let notes = |dir: &Path| {
        std::fs::read_to_string(nyx_agent::workspace_memory_path(dir)).unwrap_or_default()
    };
    assert_eq!(notes(&own).trim(), "");
    assert_eq!(notes(&global), "the staging port is 8081\n");

    // A folder that went missing never hands `/forget` to the app's folder.
    std::fs::remove_dir_all(&own).unwrap();
    let refused = slash_in(&state, id, "/forget --yes staging").unwrap_err();
    assert!(refused.contains("project folder is missing"), "{refused}");
    assert_eq!(notes(&global), "the staging port is 8081\n");
}

#[test]
fn skills_come_from_the_chats_own_folder() {
    let id = "shell-slash-scope-skill";
    let (state, own, global) = project_chat("scope-skill", id);
    for (dir, name) in [(&own, "harbor-check"), (&global, "meadow-check")] {
        let folder = dir.join(".claude").join("skills").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Check the place\n---\n\n# {name}\n\n## Steps\nlook around\n"),
        )
        .unwrap();
    }
    assert_eq!(
        slash_in(&state, id, "/harbor-check"),
        Ok("/harbor-check".into())
    );
    assert_eq!(
        slash_in(&state, id, "/meadow-check"),
        Err("Unknown command /meadow-check. Type /help for the list.".into())
    );
}

#[test]
fn project_commands_change_only_this_chat() {
    let id = "shell-slash-scope-project";
    let (state, own, global) = project_chat("scope-project", id);
    let plain = |dir: &Path| {
        nyx_core::paths::plain_path(dir)
            .to_string_lossy()
            .into_owned()
    };
    let attached = || chat::folder(&state.config_dir, id);
    assert_eq!(
        slash_in(&state, id, "/project"),
        Ok(format!("Project {}", plain(&own)))
    );
    assert_eq!(
        slash_in(&state, id, "/project clear"),
        Ok("Unbound — full desktop".into())
    );
    assert_eq!(attached(), None);
    assert!(!code_guard::is_set(id));
    assert_eq!(
        slash_in(&state, id, "/project"),
        Ok("No bound project".into())
    );

    let next = own.with_file_name("next");
    let bind = format!("/project bind {}", plain(&next));
    let running = worker(&state, id, true);
    assert_eq!(slash_in(&state, id, &bind), Err(REPLY_RUNNING.into()));
    assert!(!next.exists());
    running.mark_busy(false);

    slash_in(&state, id, &bind).expect("binds");
    assert_eq!(attached(), Some(next.clone()));
    assert!(code_guard::is_set(id));
    assert_eq!(
        slash_in(&state, id, "/project rename Dawn"),
        Ok("Renamed Dawn".into())
    );
    assert_eq!(
        slash_in(&state, id, "/project delete yes"),
        Ok("Removed project Dawn".into())
    );
    assert_eq!(attached(), None);

    let kept = global.to_string_lossy();
    assert_eq!(crate::current(&state).workspace, kept);
    assert_eq!(crate::settings::load(&state.config_dir).workspace, kept);
}
