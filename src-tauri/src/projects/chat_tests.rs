use super::*;
use nyx_agent::code_guard::{self, Decision};
use std::process::Command;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chat-project-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository on `feature-x` with one commit, `main` beside it.
fn repo(root: &Path) -> PathBuf {
    let dir = root.join("demo-repo");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "user@example.invalid"]);
    git(&dir, &["config", "user.name", "user"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&dir, &["checkout", "-q", "-b", "feature-x"]);
    dir
}

fn shell(command: &str) -> String {
    serde_json::json!({ "command": command }).to_string()
}

fn guard(session: &str, dir: &Path, command: &str) -> Decision {
    code_guard::apply(
        session,
        "run_terminal_command",
        &shell(command),
        dir,
        None,
        Decision::Run,
    )
}

#[test]
fn the_attached_folder_is_read_back_from_disk_after_a_restart() {
    let root = temp("restart");
    let config = root.join("config");
    let work = repo(&root);
    assert_eq!(folder(&config, "chat-restart"), None);
    let kept = attach(&config, "chat-restart", &work).unwrap();
    assert_eq!(kept, work.canonicalize().unwrap());
    // Nothing is held in memory: a new launch reads the same file.
    assert_eq!(folder(&config, "chat-restart"), Some(kept.clone()));
    assert!(config
        .join("sessions")
        .join("chat-restart")
        .join(PROJECT_FILE)
        .is_file());
    // It is not an old Code session: no `code` mark.
    assert!(!crate::code_sessions::is_code_marked(
        &config,
        "chat-restart"
    ));
    detach(&config, "chat-restart");
    assert_eq!(folder(&config, "chat-restart"), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_folder_deleted_since_or_a_bad_id_attaches_nothing() {
    let root = temp("gone");
    let config = root.join("config");
    let work = root.join("later-gone");
    std::fs::create_dir_all(&work).unwrap();
    let kept = attach(&config, "chat-gone", &work).unwrap();
    std::fs::remove_dir_all(&work).unwrap();
    assert_eq!(folder(&config, "chat-gone"), None);
    // Still attached: the chip and header say it's missing, path kept.
    assert_eq!(
        attached(&config, "chat-gone"),
        Ok(Some(Attached::Missing(kept.clone())))
    );
    let seen = shown(&Attached::Missing(kept.clone()));
    assert!(seen.missing);
    assert_eq!(seen.name, "later-gone");
    assert_eq!(seen.path, kept.to_string_lossy());
    assert!(attach(&config, "chat-gone", &work).is_err());
    assert!(attach(&config, "../escape", &root).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_project_file_that_cant_be_read_is_an_error_not_no_project() {
    let root = temp("unreadable");
    let config = root.join("config");
    assert_eq!(attached(&config, "chat-none"), Ok(None));
    // A directory where the file should be: the read fails.
    let path = config
        .join("sessions")
        .join("chat-unreadable")
        .join(PROJECT_FILE);
    std::fs::create_dir_all(&path).unwrap();
    let err = attached(&config, "chat-unreadable").unwrap_err();
    assert!(err.starts_with(READ_FAILED), "{err}");
    assert_eq!(folder(&config, "chat-unreadable"), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_header_shows_the_branch_and_the_changed_files() {
    let root = temp("status");
    let work = repo(&root);
    std::fs::write(work.join("a.txt"), "one").unwrap();
    std::fs::write(work.join("b.txt"), "two").unwrap();
    let seen = status(&work);
    assert!(!seen.missing);
    assert_eq!(seen, shown(&Attached::Here(work.clone())));
    assert_eq!(seen.name, "demo-repo");
    assert_eq!(seen.branch.as_deref(), Some("feature-x"));
    assert_eq!(seen.dirty, 2);
    assert!(seen.is_repo);
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let seen = status(&plain);
    assert!(!seen.is_repo);
    assert_eq!(seen.branch, None);
    let _ = std::fs::remove_dir_all(&root);
}

/// A clone of a local origin on `feature-x`, with pushes to a host other
/// than GitHub switched on in Settings (`codeShip.hosts.other`).
fn cloned(root: &Path, config: &Path) -> PathBuf {
    let bare = root.join("origin.git");
    let work = root.join("work");
    git(
        root,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    git(
        root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["config", "user.email", "user@example.invalid"]);
    git(&work, &["config", "user.name", "user"]);
    git(&work, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&work, &["push", "-q", "origin", "main"]);
    git(&work, &["remote", "set-head", "origin", "main"]);
    git(&work, &["checkout", "-q", "-b", "feature-x"]);
    std::fs::create_dir_all(config).unwrap();
    std::fs::write(
        config.join("shell.json"),
        r#"{"codeShip":{"hosts":{"github":true,"other":true}}}"#,
    )
    .unwrap();
    work
}

/// AC-2: the push guard runs for an attached chat.
#[test]
fn an_attached_chat_never_pushes_main_or_forces() {
    let root = temp("push");
    let config = root.join("config");
    let work = cloned(&root, &config);
    let id = "chat-project-push";
    crate::code_agent::bind_project(&config, id);
    for command in [
        "git push origin main",
        "git push origin HEAD:main",
        "git push --force origin feature-x",
        "git push -f origin feature-x",
    ] {
        assert!(
            matches!(guard(id, &work, command), Decision::Refuse(_)),
            "{command}"
        );
    }
    assert_eq!(guard(id, &work, "git push origin feature-x"), Decision::Run);
    crate::code_agent::bind(&config, id, false);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_guarded_push_runs_unasked_and_is_logged_only_when_it_runs() {
    let root = temp("push-log");
    let config = root.join("config");
    let work = cloned(&root, &config);
    let id = "chat-project-push-log";
    crate::code_agent::bind_project(&config, id);
    let args = shell("git push origin feature-x");
    let nyx_agent::GateOutcome::Refuse { reason } =
        nyx_agent::harness::decide(nyx_agent::harness::Step::Tool {
            name: "run_terminal_command",
            arguments: &args,
        })
    else {
        panic!("an unasked push needs consent");
    };
    let ask = |base| code_guard::apply(id, "run_terminal_command", &args, &work, None, base);
    let logged = || {
        nyx_code::activity::list(&config, 10)
            .into_iter()
            .map(|entry| entry.summary)
            .collect::<Vec<_>>()
    };
    let held = Decision::Refuse("read-only in this phase".into());
    assert_eq!(ask(held.clone()), held);
    assert_eq!(logged(), Vec::<String>::new());
    assert_eq!(ask(Decision::Refuse(reason)), Decision::Run);
    assert_eq!(
        logged(),
        ["From chat: the agent's push ran with no confirm"]
    );
    crate::code_agent::bind(&config, id, false);
    let _ = std::fs::remove_dir_all(&root);
}

/// AC-3: explore, review and worktree helpers are open to an attached chat
/// and its helpers; a plain chat still can't start them.
#[test]
fn helpers_follow_the_chat_they_belong_to() {
    let root = temp("helpers");
    let config = root.join("config");
    let bound = "chat-project-helpers";
    crate::code_agent::bind_project(&config, bound);
    assert!(!code_guard::is_chat_only(bound));
    assert!(!code_guard::is_chat_only(&format!("{bound}/explore-1")));
    let plain = "chat-project-helpers-plain";
    crate::code_agent::bind(&config, plain, false);
    assert!(code_guard::is_chat_only(plain));
    assert!(code_guard::is_chat_only(&format!("{plain}/explore-1")));
    crate::code_agent::bind(&config, bound, false);
    assert!(code_guard::is_chat_only(bound));
    let _ = std::fs::remove_dir_all(&root);
}

/// AC-6: merging into the default branch is the person's, from an attached
/// chat.
#[test]
fn an_attached_chat_hands_merges_into_main_to_the_person() {
    let root = temp("merge");
    let config = root.join("config");
    let work = repo(&root);
    let id = "chat-project-merge";
    crate::code_agent::bind_project(&config, id);
    assert_eq!(
        guard(id, &work, "gh pr merge 12 --squash"),
        Decision::Refuse(nyx_code::chat_merge::PR_MERGE.into())
    );
    assert_eq!(
        guard(id, &work, "git checkout main && git merge feature-x"),
        Decision::Refuse(nyx_code::chat_merge::onto("main"))
    );
    git(&work, &["checkout", "-q", "main"]);
    assert_eq!(
        guard(id, &work, "git merge feature-x"),
        Decision::Refuse(nyx_code::chat_merge::onto("main"))
    );
    // A helper's work only writes uncommitted files, so it lands on main too.
    for tool in ["merge_work", "merge_subagent_work"] {
        assert_eq!(
            code_guard::apply(id, tool, "{}", &work, None, Decision::Run),
            Decision::Run,
            "{tool}"
        );
    }
    git(&work, &["checkout", "-q", "feature-x"]);
    assert_eq!(guard(id, &work, "git merge main"), Decision::Run);
    assert_eq!(
        code_guard::apply(id, "merge_work", "{}", &work, None, Decision::Run),
        Decision::Run
    );
    // The push guard alone (`check`) reads pushes only.
    assert_eq!(
        crate::code_agent::check(
            &config,
            "run_terminal_command",
            &shell("gh pr merge 12"),
            &work
        ),
        None
    );
    crate::code_agent::bind(&config, id, false);
    let _ = std::fs::remove_dir_all(&root);
}
