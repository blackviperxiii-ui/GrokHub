use super::*;
use std::process::Command;

/// A fresh repository with one commit, checked out on `branch`, plus a
/// `feature-x` branch.
fn repo(tag: &str, branch: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chat-merge-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "user@example.invalid"],
        vec!["config", "user.name", "user"],
        vec!["commit", "-q", "--allow-empty", "-m", "first"],
        vec!["branch", "feature-x"],
        vec!["branch", "beta"],
        vec!["checkout", "-q", branch],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    dir
}

fn cfg() -> CodeShip {
    CodeShip::default()
}

#[test]
fn every_pull_request_merge_waits_for_the_person() {
    let dir = repo("gh", "feature-x");
    for command in [
        "gh pr merge 12 --squash",
        "gh pr merge --auto --merge",
        "GH_TOKEN=x gh pr merge 12",
        "/usr/bin/gh pr merge 12",
        "git push origin feature-x && gh pr merge 12 --squash",
        "bash -c 'gh pr merge 12'",
        "gh api -X PUT repos/o/r/pulls/12/merge",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command).as_deref(),
            Some(PR_MERGE),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Hard-action gate AC-4: the merge rule stays hard for a worker that is
/// already on the default branch (any kind hits the same `decide`).
#[test]
fn a_worker_on_main_still_cannot_merge_unattended() {
    let dir = repo("worker-main", "main");
    for command in [
        "gh pr merge 3",
        "git merge feature-x",
        "git pull origin feature-x",
    ] {
        assert!(
            decide(&dir, &cfg(), command).is_some(),
            "{command} must stay hard on main"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reading_a_pull_request_is_not_a_merge() {
    let dir = repo("ghread", "feature-x");
    for command in [
        "gh pr view 12",
        "gh pr create --base beta --title x --body y",
        "gh pr checks 12 --watch",
        "gh api repos/o/r/pulls/12",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_git_merge_onto_main_waits_for_the_person() {
    let dir = repo("onmain", "main");
    for command in [
        "git merge feature-x",
        "git merge --no-ff feature-x",
        "git pull origin feature-x",
        "git -c core.editor=true merge feature-x",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command),
            Some(onto("main")),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_switch_to_main_earlier_in_the_command_counts() {
    let dir = repo("switch", "feature-x");
    for command in [
        "git checkout main && git merge feature-x",
        "git switch main; git merge feature-x",
        "git checkout -B main && git merge feature-x",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command),
            Some(onto("main")),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_merge_into_a_branch_of_its_own_runs() {
    let dir = repo("feature", "feature-x");
    for command in [
        "git merge beta",
        "git pull origin beta",
        "git checkout -b feature-y && git merge beta",
        "git checkout -- README.md && git merge beta",
        "git status && git log --oneline -3",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn finishing_or_undoing_a_merge_on_main_runs() {
    let dir = repo("abort", "main");
    for command in ["git merge --abort", "git merge --continue", "git status"] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_branch_protected_in_settings_counts_like_main() {
    let dir = repo("extra", "beta");
    let mut ship = cfg();
    ship.extra_protected.push("beta".into());
    assert_eq!(
        decide(&dir, &ship, "git merge feature-x"),
        Some(onto("beta"))
    );
    assert_eq!(decide(&dir, &cfg(), "git merge feature-x"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_word_that_may_be_an_alias_on_main_waits() {
    let dir = repo("alias", "main");
    assert_eq!(
        decide(&dir, &cfg(), "git mrg feature-x"),
        Some(onto("main"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_merge_the_reader_cannot_follow_waits() {
    let dir = repo("hidden", "feature-x");
    assert_eq!(
        decide(&dir, &cfg(), "$(echo git) merge main").as_deref(),
        Some(UNREAD)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_merge_in_another_folder_reads_that_folders_branch() {
    let on_main = repo("c-main", "main");
    let on_feature = repo("c-feature", "feature-x");
    let command = format!("git -C {} merge feature-x", on_main.display());
    assert_eq!(decide(&on_feature, &cfg(), &command), Some(onto("main")));
    let command = format!("git -C {} merge main", on_feature.display());
    assert_eq!(decide(&on_main, &cfg(), &command), None);
}

#[test]
fn restoring_a_file_on_main_is_not_a_switch() {
    let dir = repo("restore", "main");
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    for command in [
        "git checkout README.md && git merge feature-x",
        "git checkout HEAD README.md; git merge feature-x",
        "git checkout feature-x README.md && git merge feature-x",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command),
            Some(onto("main")),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_switch_that_may_fail_keeps_main_guarded() {
    let dir = repo("failing-switch", "main");
    for command in [
        // No such branch or file: the switch fails and main stays out.
        "git checkout no-such-thing; git merge feature-x",
        "git switch no-such-thing; git merge feature-x",
        // Creating a branch that already exists fails too.
        "git checkout -b feature-x; git merge beta",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command),
            Some(UNREAD.to_string()),
            "{command}"
        );
    }
    // A real switch, or a new branch, leaves main behind.
    for command in [
        "git checkout feature-x && git merge beta",
        "git switch -c feature-z && git merge beta",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dash_switch_and_repo_override_are_treated_as_unknown() {
    let dir = repo("dash-override", "feature-x");
    assert!(decide(&dir, &cfg(), "git checkout - && git merge beta").is_some());
    assert!(decide(&dir, &cfg(), "git --git-dir=other/.git merge beta").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gh_api_query_fragment_and_graphql_merge_wait_for_the_person() {
    let dir = repo("gh-api-gaps", "feature-x");
    for command in [
        "gh api -X PUT 'repos/o/r/pulls/12/merge?sha=abc123'",
        "gh api -X PUT repos/o/r/pulls/12/merge/#frag",
        "gh api -X PUT repos/o/r/pulls/12/merge/?draft=false",
        "gh api graphql -f query='mutation { mergePullRequest(input: { pullRequestId: \"PR_1\" }) { pullRequest { merged } } }'",
        "gh api graphql -F query='mutation Merge($id: ID!) { mergePullRequest(input: {pullRequestId: $id}) { clientMutationId } }'",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command).as_deref(),
            Some(PR_MERGE),
            "{command}"
        );
    }
    for command in [
        "gh api graphql -f query='query { repository(owner: \"o\", name: \"r\") { pullRequest(number: 12) { title } } }'",
        "gh api 'repos/o/r/pulls/12?per_page=1'",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_branch_follows_cd_and_git_dash_c_target_repo() {
    let origin_main = repo("def-origin-main", "feature-x");
    let trunk_repo = repo("def-trunk", "feature-x");
    for args in [
        vec!["branch", "trunk"],
        vec!["update-ref", "refs/remotes/origin/trunk", "HEAD"],
        vec![
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
        vec!["checkout", "-q", "trunk"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&trunk_repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    assert_eq!(
        decide(
            &origin_main,
            &cfg(),
            &format!("git -C {} merge feature-x", trunk_repo.display())
        ),
        Some(onto("trunk"))
    );
    assert_eq!(
        decide(
            &origin_main,
            &cfg(),
            &format!("cd {} && git merge feature-x", trunk_repo.display())
        ),
        Some(onto("trunk"))
    );
    assert_eq!(
        decide(
            &origin_main,
            &cfg(),
            &format!(
                "cd {} && git checkout feature-x && git merge beta",
                trunk_repo.display()
            )
        ),
        None
    );

    let _ = std::fs::remove_dir_all(&origin_main);
    let _ = std::fs::remove_dir_all(&trunk_repo);
}

#[test]
fn a_pull_the_reader_cannot_follow_waits() {
    let dir = repo("hidden-pull", "feature-x");
    for command in [
        "$(echo git) pull origin main",
        "`echo git` pull origin beta",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command).as_deref(),
            Some(UNREAD),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn git_dash_c_dot_switch_then_merge_counts() {
    let dir = repo("c-dot-switch", "feature-x");
    assert_eq!(
        decide(
            &dir,
            &cfg(),
            "git -C . checkout main && git merge feature-x"
        ),
        Some(onto("main"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn git_dash_c_other_switch_then_merge_counts() {
    let cwd = repo("c-other-cwd", "feature-x");
    let other = repo("c-other-target", "feature-x");
    let command = format!(
        "git -C {} checkout main && git -C {} merge feature-x",
        other.display(),
        other.display()
    );
    assert_eq!(decide(&cwd, &cfg(), &command), Some(onto("main")));
    let _ = std::fs::remove_dir_all(&cwd);
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn git_dash_c_folds_left_to_right_before_a_switch() {
    let cwd = repo("c-fold-cwd", "feature-x");
    let parent = std::env::temp_dir().join(format!("chat-merge-c-fold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&parent);
    std::fs::create_dir_all(&parent).unwrap();
    let nested = repo("c-fold-nested", "feature-x");
    let nested_name = nested.file_name().unwrap().to_string_lossy().into_owned();
    std::fs::rename(&nested, parent.join(&nested_name)).unwrap();
    let command = format!(
        "git -C {} -C {} checkout main && git -C {} -C {} merge feature-x",
        parent.display(),
        nested_name,
        parent.display(),
        nested_name
    );
    assert_eq!(decide(&cwd, &cfg(), &command), Some(onto("main")));
    let _ = std::fs::remove_dir_all(&cwd);
    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn git_dash_c_file_restore_is_not_a_switch() {
    let dir = repo("c-restore", "feature-x");
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    assert_eq!(
        decide(
            &dir,
            &cfg(),
            "git -C . checkout -- README.md && git merge beta"
        ),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn git_dash_c_switch_that_cannot_be_resolved_fails_closed() {
    let dir = repo("c-unresolved", "feature-x");
    assert_eq!(
        decide(
            &dir,
            &cfg(),
            "git -C /no/such/chat-merge-repo checkout main && git merge beta"
        )
        .as_deref(),
        Some(UNREAD)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn updating_main_from_its_own_upstream_runs() {
    let dir = repo("sync", "main");
    for args in [
        vec!["remote", "add", "origin", "https://example.com/my-app.git"],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        vec!["branch", "--set-upstream-to=origin/main", "main"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    for command in [
        "git pull",
        "git pull --ff-only",
        "git pull --rebase",
        "git pull origin",
        "git pull origin main",
        "git pull --ff-only origin refs/heads/main",
        "git checkout feature-x && git checkout main && git pull",
        "git fetch origin && git merge --ff-only origin/main",
        "git merge --ff-only @{u}",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    for command in [
        "git pull origin feature-x",
        "git pull origin main feature-x",
        "git pull origin feature-x:main",
        "git pull . feature-x",
        "git pull --rebase origin tag v1",
        "git -c branch.main.merge=refs/heads/feature-x pull",
        "git branch -u origin/feature-x && git pull",
        "git merge feature-x",
        "git merge --ff-only feature-x",
        "git merge --ff-only origin/feature-x",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command),
            Some(onto("main")),
            "{command}"
        );
    }
    assert_eq!(
        decide(&dir, &cfg(), "gh pr merge 12").as_deref(),
        Some(PR_MERGE)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_the_gh_pr_subcommand_is_a_merge() {
    let dir = repo("gh-sub", "feature-x");
    for command in [
        "gh pr list --search merge",
        "gh pr create --title merge",
        "gh pr -R o/r view merge",
    ] {
        assert_eq!(decide(&dir, &cfg(), command), None, "{command}");
    }
    for command in [
        "gh pr -R o/r merge 12",
        "gh -R o/r pr merge 12",
        "gh pr --repo=o/r merge 12",
        "gh pr --squash merge 12",
    ] {
        assert_eq!(
            decide(&dir, &cfg(), command).as_deref(),
            Some(PR_MERGE),
            "{command}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
