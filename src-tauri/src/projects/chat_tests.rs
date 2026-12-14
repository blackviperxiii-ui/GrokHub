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

/// One tool call as the chat's agent makes it, after the gate's hard floor.
fn dispatch(dir: &Path, session: &str, name: &str, arguments: &str) -> nyx_agent::ToolOutput {
    let stop = || false;
    let ctx = nyx_agent::tools::ToolCtx {
        workspace: dir,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some(session),
    };
    nyx_agent::tools::dispatch_for_job(&ctx, name, arguments, None)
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
    // It is not a Code tab session: no `code` mark.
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
    attach(&config, "chat-gone", &work).unwrap();
    std::fs::remove_dir_all(&work).unwrap();
    assert_eq!(folder(&config, "chat-gone"), None);
    assert!(attach(&config, "chat-gone", &work).is_err());
    assert!(attach(&config, "../escape", &root).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_header_shows_the_branch_and_the_changed_files() {
    let root = temp("status");
    let work = repo(&root);
    std::fs::write(work.join("a.txt"), "one").unwrap();
    std::fs::write(work.join("b.txt"), "two").unwrap();
    let seen = status(&work);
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

/// AC-1: an attached chat gets the repo tools and commits; a plain one is
/// still turned back.
#[test]
fn an_attached_chat_codes_and_a_plain_chat_still_does_not() {
    let root = temp("power");
    let config = root.join("config");
    let _cfg = nyx_agent::perm::ConfigGuard::set(&config);
    let work = repo(&root);
    std::fs::write(work.join("notes.txt"), "hello").unwrap();

    let plain = "chat-project-plain";
    crate::code_agent::bind(&config, plain, false);
    for tool in ["repo_map", "lsp", "merge_work"] {
        let out = dispatch(&work, plain, tool, "{}");
        assert!(
            out.text
                .starts_with(nyx_agent::tools::CHAT_CODE_TOOL_REFUSED),
            "{tool}: {}",
            out.text
        );
    }
    let refused = dispatch(
        &work,
        plain,
        "run_terminal_command",
        &shell("git add notes.txt && git commit -q -m plain"),
    );
    assert!(refused.failed, "{}", refused.text);

    let bound = "chat-project-bound";
    attach(&config, bound, &work).unwrap();
    crate::code_agent::bind_project(&config, bound);
    assert!(!code_guard::is_chat_only(bound));
    for tool in ["repo_map", "lsp", "merge_work"] {
        let out = dispatch(&work, bound, tool, "{}");
        assert!(
            !out.text
                .starts_with(nyx_agent::tools::CHAT_CODE_TOOL_REFUSED),
            "{tool}: {}",
            out.text
        );
    }
    let committed = dispatch(
        &work,
        bound,
        "run_terminal_command",
        &shell("git add notes.txt && git commit -q -m from-chat && git log -1 --format=%s"),
    );
    assert!(!committed.failed, "{}", committed.text);
    assert!(committed.text.contains("from-chat"), "{}", committed.text);

    crate::code_agent::bind(&config, bound, false);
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
    git(&work, &["checkout", "-q", "feature-x"]);
    assert_eq!(guard(id, &work, "git merge main"), Decision::Run);
    // The Code tab's own guard is unchanged: it reads pushes only.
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
