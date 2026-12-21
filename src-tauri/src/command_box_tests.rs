use super::*;
use std::path::PathBuf;

const ROOT: &str = "/work/demo";
const HOME: Option<&str> = Some("/home/user");

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-shell-command-box-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A GitHub repo on `feature/x` whose default branch is `main`.
fn repo() -> Repo {
    Repo {
        ship: CodeShip::default(),
        current_branch: Some("feature/x".into()),
        default_branch: Some("main".into()),
        host: Some(Host::GitHub),
    }
}

fn judge_line(line: &str) -> Verdict {
    judge(line, ROOT, HOME, &repo())
}

fn queued(command: &str) -> Verdict {
    Verdict::Queue {
        command: command.into(),
        prompt: agent_prompt(command),
    }
}

fn blocked(command: &str, message: &str) -> Verdict {
    Verdict::Blocked {
        command: command.into(),
        message: message.into(),
    }
}

#[test]
fn a_first_run_goes_to_the_agent_with_no_card() {
    assert_eq!(
        judge_line("  cargo build  "),
        Verdict::Queue {
            command: "cargo build".into(),
            prompt: "Run this shell command in the project folder, exactly as written and once, \
                     then show me what it printed and its exit code. Don't change it or run \
                     anything else.\n\n```sh\ncargo build\n```"
                .into(),
        }
    );
}

#[test]
fn changed_text_goes_to_the_agent_too() {
    assert_eq!(
        judge_line("cargo build --release"),
        queued("cargo build --release")
    );
}

#[test]
fn a_destructive_line_goes_to_the_agent_without_a_card() {
    assert_eq!(judge_line("rm -r target"), queued("rm -r target"));
}

#[test]
fn a_push_to_main_is_blocked_with_the_guards_message() {
    assert_eq!(
        judge_line("git push origin main"),
        blocked(
            "git push origin main",
            "main is the main or default branch. The app never pushes to it; make a branch first.",
        )
    );
    assert_eq!(
        judge_line("git push origin HEAD:refs/heads/main"),
        blocked(
            "git push origin HEAD:refs/heads/main",
            "main is the main or default branch. The app never pushes to it; make a branch first.",
        )
    );
}

#[test]
fn force_pushes_are_blocked() {
    for line in [
        "git push --force",
        "git push -f origin feature/x",
        "git push --force-with-lease origin feature/x",
        "git push origin +feature/x",
        "cargo test && git push -uf origin feature/x",
    ] {
        assert_eq!(judge_line(line), blocked(line, FORCE_PUSH), "{line}");
    }
}

#[test]
fn a_push_of_a_feature_branch_goes_to_the_agent() {
    assert_eq!(
        judge_line("git push -u origin feature/x"),
        queued("git push -u origin feature/x")
    );
}

#[test]
fn a_bare_push_on_the_default_branch_is_blocked() {
    let on_main = Repo {
        current_branch: Some("main".into()),
        ..repo()
    };
    assert_eq!(
        judge("git push", ROOT, HOME, &on_main),
        blocked(
            "git push",
            "main is the main or default branch. The app never pushes to it; make a branch first.",
        )
    );
}

#[test]
fn a_push_to_a_protected_branch_or_with_no_origin_is_blocked() {
    let protected = Repo {
        ship: CodeShip {
            extra_protected: vec!["main".into(), "release".into()],
            ..CodeShip::default()
        },
        ..repo()
    };
    assert_eq!(
        judge("git -C . push origin release", ROOT, HOME, &protected),
        blocked(
            "git -C . push origin release",
            "release is protected in Settings → Code, so it isn't pushed.",
        )
    );
    let no_origin = Repo {
        host: None,
        ..repo()
    };
    assert_eq!(
        judge("git push", ROOT, HOME, &no_origin),
        blocked("git push", "This repo has no origin remote to push to.")
    );
}

#[test]
fn a_path_outside_the_project_is_refused() {
    assert_eq!(
        judge_line("cat /etc/hosts"),
        blocked("cat /etc/hosts", OUTSIDE)
    );
    assert_eq!(judge_line("cd .. && ls"), blocked("cd .. && ls", OUTSIDE));
    assert_eq!(judge_line("ls src/app"), queued("ls src/app"));
}

#[test]
fn empty_and_multi_line_lines_are_refused() {
    assert_eq!(judge_line("   "), blocked("", EMPTY));
    assert_eq!(
        judge_line("ls\nrm -r src"),
        blocked("ls\nrm -r src", ONE_LINE)
    );
}

#[test]
fn the_prompt_fence_outlasts_backticks_in_the_command() {
    assert_eq!(
        agent_prompt("echo ```"),
        "Run this shell command in the project folder, exactly as written and once, \
         then show me what it printed and its exit code. Don't change it or run \
         anything else.\n\n````sh\necho ```\n````"
    );
}

#[test]
fn check_queues_a_line_that_stays_in_the_project_and_blocks_one_that_leaves_it() {
    let work = temp_dir("check-ws");
    let Verdict::Queue { prompt, .. } = check(&work, "ls", CodeShip::default()) else {
        panic!("ls must go to the agent");
    };
    assert!(prompt.ends_with("```sh\nls\n```"), "{prompt}");
    assert_eq!(
        check(&work, "cat /etc/hosts", CodeShip::default()),
        blocked("cat /etc/hosts", OUTSIDE)
    );
    assert_eq!(
        check(&work, "rm -r target", CodeShip::default()),
        queued("rm -r target")
    );
    let _ = std::fs::remove_dir_all(&work);
}

/// A line with a key-shaped value in it, written in two parts.
fn keyed_line() -> String {
    format!(
        "curl -H \"Authorization: Bearer {}{}\" https://api.example.com/v1/x",
        "sk-abcdefghij", "klmnopqrstuv"
    )
}

#[test]
fn a_line_with_a_key_in_it_goes_with_no_card() {
    let line = keyed_line();
    assert_eq!(judge(&line, ROOT, HOME, &repo()), queued(&line));
}

/// Lines with a secret the Code tab's word redactor does not know and the
/// debug bundle hides. The key-shaped values are written in two parts.
fn other_keyed_lines() -> Vec<String> {
    vec![
        // Bare tokens, told by their shape.
        format!(
            "python push.py --hub {}{}",
            "hf_AbCdEfGhIjKlMnOp", "QrStUvWxYz0123456789"
        ),
        format!(
            "node bot.js --slack {}{}",
            "xoxb-123456789012", "-abcdefghijkl"
        ),
        format!(
            "aws configure set aws_access_key_id {}{}",
            "AKIAABCDEF", "GHIJKLMNOP"
        ),
        // A password in a URL.
        format!(
            "curl https://user:{}@example.com/o/r.tar.gz -o r.tar.gz",
            "hunter2fake"
        ),
        // `KEY=value` and `--key=value`, told by the key's name.
        "API_KEY=plainvalue123 npm run deploy".to_string(),
        "mysqldump -u root --password=hunter2fake demo".to_string(),
        // A header whose credential is not a key shape, or is a short one.
        format!(
            "curl -H \"Authorization: Basic {}\" https://api.example.com",
            "YWRtaW46aHVudGVyMmZha2U="
        ),
        "curl -H \"Authorization: Bearer short123\" https://api.example.com".to_string(),
    ]
}

#[test]
fn a_line_with_any_secret_the_debug_bundle_hides_goes_with_no_card() {
    for line in other_keyed_lines() {
        assert_eq!(judge(&line, ROOT, HOME, &repo()), queued(&line), "{line}");
    }
}

#[test]
fn push_guard_blocks_git_exe_two_word_flags_and_project_fence_bypasses() {
    let dir = temp_dir("push-bypass");
    let main_repo = Repo {
        ship: CodeShip::default(),
        current_branch: Some("main".into()),
        default_branch: Some("main".into()),
        host: Some(Host::GitHub),
    };
    for cmd in [
        "git.exe push --force",
        "git.exe push origin main --force",
        "git --work-tree . push --force",
        "git --git-dir .git push origin feature/x --force",
        "git --namespace ns push --force",
    ] {
        assert_eq!(
            judge(cmd, ROOT, HOME, &main_repo),
            blocked(cmd, FORCE_PUSH),
            "{cmd}"
        );
    }
    for cmd in [
        "git.exe push",
        "git --work-tree . push origin main",
        "git --git-dir .git push",
    ] {
        assert!(
            matches!(judge(cmd, ROOT, HOME, &main_repo), Verdict::Blocked { .. }),
            "expected main push blocked: {cmd}"
        );
    }
    assert!(matches!(
        check(&dir, "git.exe push --force", CodeShip::default()),
        Verdict::Blocked { .. }
    ));
    for cmd in [
        "cat</etc/passwd",
        "cat ${HOME}/secrets",
        r"type %USERPROFILE%\secrets",
    ] {
        let v = judge(cmd, ROOT, HOME, &main_repo);
        assert!(
            matches!(v, Verdict::Blocked { .. }),
            "expected OUTSIDE block for {cmd}, got {v:?}"
        );
    }
    for cmd in [
        "(git push --force)",
        "$(git push origin main)",
        "\\git push --all",
        "{git push --prune origin}",
        "git push origin :main",
        "git push --repo=origin heads/main",
    ] {
        assert!(
            matches!(judge(cmd, ROOT, HOME, &main_repo), Verdict::Blocked { .. }),
            "expected wrapped/flagged push blocked: {cmd}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
