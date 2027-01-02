#![cfg(unix)]

use super::*;
use std::process::Command;

fn try_git(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
    )
}

fn sh_git(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = try_git(dir, args);
    assert!(ok, "git {args:?}: {out}");
    out
}

struct Fixture {
    root: PathBuf,
    work: PathBuf,
    config: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.work.join(rel), text).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.work.join(rel)).unwrap()
    }

    fn save(&self, message: &str) {
        sh_git(&self.work, &["add", "-A"]);
        sh_git(&self.work, &["commit", "-q", "-m", message]);
    }

    fn list(&self) -> Conflicts {
        list(&self.work).unwrap()
    }

    fn holds(&self, rel: &str) -> Holds {
        self.list()
            .files
            .iter()
            .find(|f| f.path == rel)
            .unwrap_or_else(|| panic!("{rel} is not in conflict"))
            .holds
    }

    fn pick(&self, rel: &str, which: Pick) -> Result<Picked, String> {
        pick(&self.config, &self.work, rel, which)
    }
}

/// `mine` and `side` both change `a[1].txt`; `side` deletes `gone.txt`, which
/// `mine` changed.
fn repo(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("code-conflict-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let f = Fixture {
        work: root.join("work"),
        config: root.join("config"),
        root,
    };
    std::fs::create_dir_all(f.work.join("sub")).unwrap();
    std::fs::create_dir_all(&f.config).unwrap();
    sh_git(&f.work, &["init", "-q", "-b", "mine"]);
    f.write("a[1].txt", "base\n");
    f.write("a1.txt", "a glob would match this\n");
    f.write("gone.txt", "base\n");
    f.save("base");
    sh_git(&f.work, &["switch", "-q", "-c", "side"]);
    f.write("a[1].txt", "theirs\n");
    std::fs::remove_file(f.work.join("gone.txt")).unwrap();
    f.save("side");
    sh_git(&f.work, &["switch", "-q", "mine"]);
    f.write("a[1].txt", "ours\n");
    f.write("gone.txt", "ours\n");
    f.save("mine");
    f
}

fn merging(tag: &str) -> Fixture {
    let f = repo(tag);
    assert!(!try_git(&f.work, &["merge", "side"]).0);
    f
}

#[test]
fn a_merge_lists_its_files_and_the_command_that_ends_it() {
    let f = merging("list");
    let want = Conflicts {
        operation: Some(Operation::Merge),
        finish: Some("git merge --continue".into()),
        files: vec![
            File {
                path: "a[1].txt".into(),
                holds: Holds::Markers,
                ours_deleted: false,
                theirs_deleted: false,
                blocked: None,
            },
            File {
                path: "gone.txt".into(),
                holds: Holds::Ours,
                ours_deleted: false,
                theirs_deleted: true,
                blocked: None,
            },
        ],
    };
    assert_eq!(f.list(), want);
    // From a folder inside the repository the paths are the same.
    std::fs::create_dir_all(f.work.join("sub")).unwrap();
    assert_eq!(list(&f.work.join("sub")).unwrap(), want);
}

#[test]
fn a_clean_repository_and_a_plain_folder_have_none() {
    let f = repo("none");
    assert_eq!(f.list(), Conflicts::default());
    assert_eq!(list(&f.config).unwrap(), Conflicts::default());
}

#[test]
fn ours_then_theirs_then_resolved_and_the_merge_finishes() {
    let f = merging("pick");
    f.pick("a[1].txt", Pick::Ours).unwrap();
    assert_eq!(f.read("a[1].txt"), "ours\n");
    // Still in conflict, so another pick can follow.
    assert_eq!(f.holds("a[1].txt"), Holds::Ours);
    f.pick("a[1].txt", Pick::Theirs).unwrap();
    assert_eq!(f.read("a[1].txt"), "theirs\n");
    assert_eq!(f.holds("a[1].txt"), Holds::Theirs);

    let left = mark_resolved(&f.work, "a[1].txt").unwrap();
    assert_eq!(left.files.len(), 1);
    assert_eq!(left.files[0].path, "gone.txt");

    // Theirs deleted this one.
    f.pick("gone.txt", Pick::Theirs).unwrap();
    assert!(!f.work.join("gone.txt").exists());
    assert_eq!(f.holds("gone.txt"), Holds::Theirs);
    let left = mark_resolved(&f.work, "gone.txt").unwrap();
    assert_eq!(left.files, []);
    assert_eq!(left.finish.as_deref(), Some("git merge --continue"));

    sh_git(&f.work, &["merge", "--continue"]);
    assert_eq!(sh_git(&f.work, &["show", "HEAD:a[1].txt"]), "theirs");
    assert_eq!(
        sh_git(&f.work, &["ls-tree", "--name-only", "HEAD"]),
        "a1.txt\na[1].txt"
    );
    assert_eq!(f.list(), Conflicts::default());
}

#[test]
fn by_hand_needs_the_markers_gone_first() {
    let f = merging("hand");
    assert_eq!(
        mark_resolved(&f.work, "a[1].txt"),
        Err("This file still has conflict markers. Edit it, or pick Ours or Theirs.".into())
    );
    // Manual after a pick puts the markers back.
    f.pick("a[1].txt", Pick::Ours).unwrap();
    f.pick("a[1].txt", Pick::Manual).unwrap();
    assert_eq!(f.holds("a[1].txt"), Holds::Markers);
    let text = f.read("a[1].txt");
    assert!(text.contains("ours\n=======\ntheirs\n"), "{text}");

    // Manual never writes over what was typed.
    f.write("a[1].txt", "both\n");
    let picked = f.pick("a[1].txt", Pick::Manual).unwrap();
    assert_eq!(picked.kept, None);
    assert_eq!(f.read("a[1].txt"), "both\n");
    assert_eq!(f.holds("a[1].txt"), Holds::Edited);
    mark_resolved(&f.work, "a[1].txt").unwrap();
    assert_eq!(sh_git(&f.work, &["show", ":a[1].txt"]), "both");
}

#[test]
fn a_pick_over_hand_edits_keeps_a_copy() {
    let f = merging("kept");
    f.write("a[1].txt", "an hour of work\n");
    let picked = f.pick("a[1].txt", Pick::Theirs).unwrap();
    assert_eq!(f.read("a[1].txt"), "theirs\n");
    let copy = Path::new(&picked.kept.unwrap()).join("a[1].txt");
    assert_eq!(std::fs::read_to_string(copy).unwrap(), "an hour of work\n");
    // A side can be checked out again, so nothing more is kept.
    assert_eq!(f.pick("a[1].txt", Pick::Ours).unwrap().kept, None);
}

#[test]
fn only_a_file_in_conflict_is_touched() {
    let f = merging("other");
    for rel in ["a1.txt", "../config", "*", ""] {
        assert_eq!(
            f.pick(rel, Pick::Ours),
            Err("That file isn't in conflict any more.".into()),
            "{rel}"
        );
        assert_eq!(
            mark_resolved(&f.work, rel),
            Err("That file isn't in conflict any more.".into()),
            "{rel}"
        );
    }
    assert_eq!(f.read("a1.txt"), "a glob would match this\n");
}

#[test]
fn a_link_is_left_for_the_terminal() {
    let f = merging("link");
    let outside = f.root.join("outside.txt");
    std::fs::write(&outside, "private\n").unwrap();
    std::fs::remove_file(f.work.join("a[1].txt")).unwrap();
    std::os::unix::fs::symlink(&outside, f.work.join("a[1].txt")).unwrap();
    assert_eq!(f.list().files[0].blocked.as_deref(), Some(NOT_PLAIN));
    assert_eq!(f.pick("a[1].txt", Pick::Ours), Err(NOT_PLAIN.into()));
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "private\n");
}

#[test]
fn a_program_the_repository_names_never_runs() {
    let f = merging("program");
    f.pick("a[1].txt", Pick::Ours).unwrap();
    sh_git(&f.work, &["config", "merge.mine.driver", "touch ran"]);
    f.write(".gitattributes", "*.txt merge=mine\n");
    assert_eq!(
        f.pick("a[1].txt", Pick::Manual),
        Err(
            "This repository's own git config sets merge.mine.driver; resolve this from your terminal."
                .into()
        )
    );
    sh_git(&f.work, &["config", "core.gitProxy", "touch ran"]);
    assert_eq!(
        list(&f.work),
        Err(
            "This repository's own git config sets core.gitproxy; resolve this from your terminal."
                .into()
        )
    );
    assert!(!f.work.join("ran").exists());
}

#[test]
fn rebase_cherry_pick_and_revert_are_named() {
    let f = repo("rebase");
    assert!(!try_git(&f.work, &["rebase", "side"]).0);
    let found = f.list();
    assert_eq!(found.operation, Some(Operation::Rebase));
    assert_eq!(found.finish.as_deref(), Some("git rebase --continue"));
    // In a rebase "ours" is the branch rebased onto.
    f.pick("a[1].txt", Pick::Ours).unwrap();
    assert_eq!(f.read("a[1].txt"), "theirs\n");

    let f = repo("cherry");
    assert!(!try_git(&f.work, &["cherry-pick", "side"]).0);
    assert_eq!(f.list().operation, Some(Operation::CherryPick));

    let f = repo("revert");
    f.write("a[1].txt", "later\n");
    f.save("later");
    assert!(!try_git(&f.work, &["revert", "--no-edit", "HEAD~1"]).0);
    assert_eq!(f.list().operation, Some(Operation::Revert));
}

#[test]
fn what_a_stopped_sequence_left_is_named() {
    let f = repo("sequence");
    assert!(!try_git(&f.work, &["cherry-pick", "side", "side~1"]).0);
    sh_git(&f.work, &["reset", "-q", "--hard"]);
    assert_eq!(f.list().operation, Some(Operation::CherryPick));
    sh_git(&f.work, &["cherry-pick", "--quit"]);
    assert_eq!(f.list().operation, None);

    f.write("a[1].txt", "later\n");
    f.save("later");
    assert!(!try_git(&f.work, &["revert", "--no-edit", "HEAD~1", "HEAD"]).0);
    sh_git(&f.work, &["reset", "-q", "--hard"]);
    assert_eq!(f.list().operation, Some(Operation::Revert));
}

#[test]
fn markers_of_another_length_are_still_markers() {
    for size in ["12", "4"] {
        let f = repo(&format!("size{size}"));
        f.write(
            ".gitattributes",
            &format!("*.txt conflict-marker-size={size}\n"),
        );
        f.save("attributes");
        assert!(!try_git(&f.work, &["merge", "side"]).0);
        assert_eq!(f.holds("a[1].txt"), Holds::Markers, "{size}");
        assert_eq!(
            mark_resolved(&f.work, "a[1].txt"),
            Err(STILL_MARKED.into()),
            "{size}"
        );
    }
}

/// `core.autocrlf` with CRLF already in the commits, common on Windows.
#[test]
fn a_side_stored_with_crlf_is_still_that_side() {
    let f = repo("crlf");
    f.write("a[1].txt", "ours\r\n");
    f.save("crlf");
    assert!(!try_git(&f.work, &["merge", "side"]).0);
    sh_git(&f.work, &["config", "core.autocrlf", "true"]);
    f.pick("a[1].txt", Pick::Ours).unwrap();
    assert_eq!(f.read("a[1].txt"), "ours\r\n");
    assert_eq!(f.holds("a[1].txt"), Holds::Ours);
    // Not hand edits, so there is nothing to keep, and Manual works.
    assert_eq!(f.pick("a[1].txt", Pick::Manual).unwrap().kept, None);
    assert_eq!(f.holds("a[1].txt"), Holds::Markers);
}

#[test]
fn conflicts_resolve_with_the_repositorys_own_settings_and_in_a_submodule() {
    let f = merging("own-config");
    for (key, value) in [
        ("core.sshCommand", "ssh -i key"),
        ("credential.helper", "store"),
        ("filter.lfs.clean", "cat"),
        ("filter.lfs.smudge", "cat"),
    ] {
        sh_git(&f.work, &["config", key, value]);
        assert_eq!(f.holds("a[1].txt"), Holds::Markers, "{key}");
        f.pick("a[1].txt", Pick::Theirs).unwrap();
        assert_eq!(f.read("a[1].txt"), "theirs\n");
        f.pick("a[1].txt", Pick::Manual).unwrap();
    }

    let mut f = repo("submodule");
    let outer = f.root.join("outer");
    std::fs::create_dir_all(&outer).unwrap();
    sh_git(&outer, &["init", "-q"]);
    sh_git(
        &outer,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            f.work.to_str().unwrap(),
            "inner",
        ],
    );
    f.work = outer.join("inner");
    assert!(!try_git(&f.work, &["merge", "origin/side"]).0);
    assert_eq!(f.holds("a[1].txt"), Holds::Markers);
    f.pick("a[1].txt", Pick::Theirs).unwrap();
    assert_eq!(f.read("a[1].txt"), "theirs\n");
    let left = mark_resolved(&f.work, "a[1].txt").unwrap();
    assert_eq!(left.files.len(), 1);
}
