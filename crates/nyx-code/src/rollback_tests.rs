#![cfg(unix)]

use super::*;
use crate::ship::Hosts;
use std::path::PathBuf;
use std::process::Command;

/// git with no global or system config: a signing key or hook set there
/// would make each commit slow or fail.
fn sh_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fixture {
    root: PathBuf,
    bare: PathBuf,
    work: PathBuf,
    config: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn commit(f: &Fixture, text: &str, message: &str) -> String {
    std::fs::write(f.work.join("a.txt"), text).unwrap();
    sh_git(&f.work, &["add", "a.txt"]);
    sh_git(&f.work, &["commit", "-q", "-m", message]);
    sh_git(&f.work, &["rev-parse", "HEAD"])
}

/// A repo with a local bare origin, `main` pushed, and `fix` checked out
/// with two commits pushed.
fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("code-revert-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bare = root.join("origin.git");
    let work = root.join("work");
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    sh_git(
        &root,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    sh_git(
        &root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    sh_git(&work, &["config", "user.name", "t"]);
    sh_git(&work, &["config", "user.email", "t@example.invalid"]);
    // Whatever the machine's own git config says.
    sh_git(&work, &["config", "commit.gpgsign", "false"]);
    let f = Fixture {
        root,
        bare,
        work,
        config,
    };
    commit(&f, "one\n", "one");
    sh_git(&f.work, &["push", "-q", "origin", "main"]);
    sh_git(&f.work, &["remote", "set-head", "origin", "main"]);
    sh_git(&f.work, &["switch", "-q", "-c", "fix"]);
    commit(&f, "two\n", "two");
    commit(&f, "three\n", "three");
    sh_git(&f.work, &["push", "-q", "origin", "fix"]);
    f
}

fn origin_sha(f: &Fixture, branch: &str) -> String {
    sh_git(&f.bare, &["rev-parse", &format!("refs/heads/{branch}")])
}

fn head(f: &Fixture) -> String {
    sh_git(&f.work, &["rev-parse", "HEAD"])
}

/// The defaults, with the local origin allowed as a host.
fn both_hosts() -> CodeShip {
    CodeShip {
        hosts: Hosts {
            github: true,
            other: true,
        },
        ..CodeShip::default()
    }
}

fn seen(p: &RevertPlan) -> Seen {
    Seen {
        revert_command: p.revert_command.clone(),
        push_command: p.push_command.clone(),
        backup: p.backup.clone(),
    }
}

fn branches(f: &Fixture) -> String {
    sh_git(&f.work, &["branch", "--format=%(refname:short)"])
}

fn go(f: &Fixture, cfg: &CodeShip, sha: &str) -> Result<Reverted, String> {
    let p = plan(&f.config, &f.work, cfg, sha);
    revert(
        &f.config,
        &f.work,
        cfg,
        sha,
        true,
        &seen(&p),
    )
}

#[test]
fn a_revert_is_a_new_commit_pushed_through_the_guard() {
    let f = fixture("ok");
    let three = head(&f);
    let short = sh_git(&f.work, &["rev-parse", "--short", &three]);
    let p = plan(&f.config, &f.work, &both_hosts(), &three);
    assert_eq!(p.blocked, None);
    assert_eq!(p.subject, "three");
    assert_eq!(p.revert_command, format!("git revert --no-edit {three}"));
    assert_eq!(
        p.push_command.as_deref(),
        Some("git push --porcelain origin HEAD:refs/heads/fix")
    );
    assert_eq!(p.backup, format!("nyx-backup/fix-{}", &three[..12]));
    // Reading the plan makes nothing.
    assert_eq!(branches(&f), "fix\nmain");

    let done = go(&f, &both_hosts(), &three).unwrap();
    let now = head(&f);
    assert_eq!(
        done.summary,
        format!(
            "Reverted {short} as new commit {}. Pushed fix to origin.",
            done.commit
        )
    );
    // The backup branch holds the commit from before, on this computer only.
    assert_eq!(done.backup, p.backup);
    assert_eq!(sh_git(&f.work, &["rev-parse", &p.backup]), three);
    assert_eq!(
        sh_git(&f.bare, &["branch", "--format=%(refname:short)"]),
        "fix\nmain"
    );
    // History is kept: the reverted commit is the new one's parent, and the
    // file is back to what it was before it.
    assert_eq!(sh_git(&f.work, &["rev-parse", "HEAD~1"]), three);
    assert_eq!(
        std::fs::read_to_string(f.work.join("a.txt")).unwrap(),
        "two\n"
    );
    assert_eq!(
        sh_git(&f.work, &["log", "-n1", "--format=%s"]),
        "Revert \"three\""
    );
    // The push landed, fast-forward only.
    assert_eq!(origin_sha(&f, "fix"), now);
    sh_git(&f.bare, &["merge-base", "--is-ancestor", &three, &now]);

    let log = crate::activity::list_for(&f.config, &f.work, 10);
    assert_eq!(log[0].summary, "Pushed fix to origin.");
    assert_eq!(log[1].command, format!("git revert --no-edit {three}"));
    assert_eq!(log[1].approved_by, "user");
}

#[test]
fn main_and_the_default_branch_are_never_reverted_and_pushed() {
    let f = fixture("main");
    sh_git(&f.work, &["switch", "-q", "main"]);
    let one = head(&f);
    let before = origin_sha(&f, "main");
    let p = plan(&f.config, &f.work, &both_hosts(), &one);
    let why =
        "main is the main or default branch. The app never pushes to it; make a branch first.";
    assert_eq!(p.blocked.as_deref(), Some(why));
    assert_eq!(go(&f, &both_hosts(), &one), Err(why.to_string()));
    // Nothing changed, here or on origin.
    assert_eq!(head(&f), one);
    assert_eq!(origin_sha(&f, "main"), before);
    let log = crate::activity::list_for(&f.config, &f.work, 10);
    assert_eq!(log[0].approved_by, "none");
    assert_eq!(log[0].kind, crate::activity::Kind::Blocked);
}

#[test]
fn it_always_asks() {
    let f = fixture("ask");
    let three = head(&f);
    let cfg = both_hosts();
    let p = plan(&f.config, &f.work, &cfg, &three);
    let out = revert(
        &f.config,
        &f.work,
        &cfg,
        &three,
        false,
        &seen(&p),
    );
    assert_eq!(out, Err("A revert always asks first.".to_string()));
    assert_eq!(head(&f), three);
}

#[test]
fn a_confirm_for_another_commit_or_branch_is_refused() {
    let f = fixture("stale");
    let three = head(&f);
    let two = sh_git(&f.work, &["rev-parse", "HEAD~1"]);
    let p = plan(&f.config, &f.work, &both_hosts(), &two);
    let wrong = revert(
        &f.config,
        &f.work,
        &both_hosts(),
        &three,
        true,
        &seen(&p),
    );
    assert_eq!(
        wrong,
        Err("The branch changed since you confirmed. Check the commands and confirm again.".into())
    );
    let p = plan(&f.config, &f.work, &both_hosts(), &three);
    let other = revert(
        &f.config,
        &f.work,
        &both_hosts(),
        &three,
        true,
        &Seen {
            push_command: Some("git push origin other".into()),
            ..seen(&p)
        },
    );
    assert!(other.unwrap_err().starts_with("The branch changed"));
    assert_eq!(head(&f), three);
    assert_eq!(origin_sha(&f, "fix"), three);
}

#[test]
fn dirty_trees_merges_and_strangers_are_refused() {
    let f = fixture("refuse");
    let three = head(&f);
    std::fs::write(f.work.join("a.txt"), "local edit\n").unwrap();
    assert_eq!(
        plan(&f.config, &f.work, &both_hosts(), &three)
            .blocked
            .as_deref(),
        Some("Commit or stash your changes first; a revert needs a clean working tree.")
    );
    sh_git(&f.work, &["checkout", "--", "a.txt"]);

    assert_eq!(
        plan(
            &f.config,
            &f.work,
            &both_hosts(),
            "0123456789abcdef0123456789abcdef01234567"
        )
        .blocked
        .as_deref(),
        Some("That commit isn't on this branch.")
    );
    assert_eq!(
        plan(&f.config, &f.work, &both_hosts(), "HEAD")
            .blocked
            .as_deref(),
        Some("That commit isn't on this branch.")
    );

    sh_git(&f.work, &["switch", "-q", "-c", "side", "main"]);
    std::fs::write(f.work.join("b.txt"), "b\n").unwrap();
    sh_git(&f.work, &["add", "b.txt"]);
    sh_git(&f.work, &["commit", "-q", "-m", "side"]);
    sh_git(&f.work, &["switch", "-q", "fix"]);
    sh_git(
        &f.work,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    let merge = head(&f);
    assert_eq!(
        plan(&f.config, &f.work, &both_hosts(), &merge)
            .blocked
            .as_deref(),
        Some("That's a merge commit. A project chat reverts one commit at a time.")
    );
    assert_eq!(head(&f), merge);
}

#[test]
fn a_conflict_stops_and_leaves_the_tree_as_it_was() {
    let f = fixture("conflict");
    let two = sh_git(&f.work, &["rev-parse", "HEAD~1"]);
    let three = head(&f);
    assert_eq!(
        go(&f, &both_hosts(), &two),
        Err("The revert hit a conflict, so it was stopped and nothing changed. Fix it by hand, or revert a newer commit first.".into())
    );
    assert_eq!(head(&f), three);
    assert_eq!(branches(&f), "fix\nmain");
    assert_eq!(sh_git(&f.work, &["status", "--porcelain"]), "");
    assert!(!f.work.join(".git/REVERT_HEAD").exists());
    assert_eq!(origin_sha(&f, "fix"), three);
}

#[test]
fn commits_lists_the_branch_newest_first() {
    let f = fixture("list");
    let list = commits(&f.work, SHOW);
    let subjects: Vec<&str> = list.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["three", "two", "one"]);
    assert_eq!(list[0].sha, head(&f));
    assert!(list.iter().all(|c| !c.merge && c.short.len() >= 7));
}

#[test]
fn a_yes_from_before_a_new_commit_is_refused() {
    let f = fixture("moved");
    let three = head(&f);
    let p = plan(&f.config, &f.work, &both_hosts(), &three);
    let four = commit(&f, "four\n", "four");
    sh_git(&f.work, &["push", "-q", "origin", "fix"]);
    let out = revert(
        &f.config,
        &f.work,
        &both_hosts(),
        &three,
        true,
        &seen(&p),
    );
    assert_eq!(
        out,
        Err("The branch changed since you confirmed. Check the commands and confirm again.".into())
    );
    assert_eq!(head(&f), four);
    assert_eq!(branches(&f), "fix\nmain");
}

#[test]
fn unpushed_commits_keep_the_revert_on_this_computer() {
    let f = fixture("local");
    let three = head(&f);
    let four = commit(&f, "four\n", "four");
    let p = plan(&f.config, &f.work, &both_hosts(), &four);
    assert_eq!(p.blocked, None);
    assert_eq!(p.push_command, None);
    let done = go(&f, &both_hosts(), &four).unwrap();
    assert!(
        done.summary.ends_with(
            "This branch has commits that aren't on origin, so the revert stays on this computer."
        ),
        "{}",
        done.summary
    );
    assert_eq!(sh_git(&f.work, &["rev-parse", "HEAD~1"]), four);
    assert_eq!(sh_git(&f.work, &["rev-parse", &p.backup]), four);
    // The unpushed commit never reached origin.
    assert_eq!(origin_sha(&f, "fix"), three);
}

#[test]
fn a_backup_branch_that_holds_another_commit_stops_the_revert() {
    let f = fixture("taken");
    let three = head(&f);
    let p = plan(&f.config, &f.work, &both_hosts(), &three);
    sh_git(&f.work, &["branch", &p.backup, "main"]);
    assert_eq!(
        go(&f, &both_hosts(), &three),
        Err("The backup branch couldn't be made, so nothing was reverted.".into())
    );
    assert_eq!(head(&f), three);
    assert_eq!(
        sh_git(&f.work, &["rev-parse", &p.backup]),
        sh_git(&f.work, &["rev-parse", "main"])
    );
}

#[test]
fn a_repository_that_names_a_merge_program_or_signs_is_refused() {
    let f = fixture("driver");
    let three = head(&f);
    let blocked = || plan(&f.config, &f.work, &both_hosts(), &three).blocked;
    sh_git(&f.work, &["config", "merge.mine.driver", "touch ran"]);
    assert_eq!(
        blocked().as_deref(),
        Some("This repository's own git config sets merge.mine.driver; push from your terminal.")
    );
    sh_git(&f.work, &["config", "--unset", "merge.mine.driver"]);
    sh_git(&f.work, &["config", "commit.gpgsign", "true"]);
    assert_eq!(
        blocked().as_deref(),
        Some("This repository signs its commits, which the app cannot do; commit from your terminal.")
    );
    sh_git(&f.work, &["config", "commit.gpgsign", "false"]);
    assert_eq!(blocked(), None);
}

#[test]
fn a_failure_that_is_no_conflict_is_not_called_one() {
    let f = fixture("empty");
    commit(&f, "two\n", "back to two by hand");
    let three = sh_git(&f.work, &["rev-parse", "HEAD~1"]);
    let before = head(&f);
    let why = go(&f, &both_hosts(), &three).unwrap_err();
    assert!(
        why.starts_with("git couldn't make the revert, so nothing changed: "),
        "{why}"
    );
    assert_eq!(head(&f), before);
    assert!(!f.work.join(".git/REVERT_HEAD").exists());
    assert_eq!(branches(&f), "fix\nmain");
}
