use super::*;
use crate::repo;

/// A repo on `feature` that diverged from `main` (a.txt), with an
/// uncommitted edit made before the turn (b.txt), a turn mark, then one edit
/// in the turn (c.txt) and one new file in the turn (d.txt).
fn fixture(name: &str) -> Option<(PathBuf, PathBuf)> {
    let root = std::env::temp_dir().join(format!("nyx-code-range-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("ws");
    let config = root.join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| git_env(&dir, args, &[]).unwrap().0;
    if run(&["init", "-q", "-b", "main"]) != 0 {
        return None; // git missing on this runner
    }
    run(&["config", "user.email", "t@example.invalid"]);
    run(&["config", "user.name", "t"]);
    for (f, body) in [("a.txt", "a1\n"), ("b.txt", "b1\n"), ("c.txt", "c1\n")] {
        std::fs::write(dir.join(f), body).unwrap();
    }
    std::fs::write(dir.join(".gitignore"), "skip.log\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "base"]);
    run(&["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("a.txt"), "a2\n").unwrap();
    run(&["commit", "-q", "-am", "feature edit"]);
    std::fs::write(dir.join("b.txt"), "b2\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::write(dir.join("c.txt"), "c2\n").unwrap();
    std::fs::write(dir.join("d.txt"), "d1\n").unwrap();
    std::fs::write(dir.join("skip.log"), "ignored\n").unwrap();
    Some((root, dir))
}

fn paths(files: &[Changed]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|f| (f.path.as_str(), f.status.as_str()))
        .collect()
}

#[test]
fn each_range_lists_exactly_its_files_and_hunks() {
    let Some((root, dir)) = fixture("modes") else {
        return;
    };
    let config = root.join("cfg");

    // Uncommitted: everything since the last commit, from git status.
    let mut now: Vec<String> = repo::repo(&dir).files.into_iter().map(|f| f.path).collect();
    now.sort();
    assert_eq!(now, ["b.txt", "c.txt", "d.txt"]);

    let turn = changes(&config, &dir, Range::Turn).unwrap();
    assert_eq!(
        paths(&turn.files),
        [("c.txt", "modified"), ("d.txt", "added")]
    );
    assert_eq!(turn.base, None);
    let c = diff(&config, &dir, "c.txt", Range::Turn).unwrap();
    let body: Vec<&str> = c
        .text
        .lines()
        .skip_while(|l| !l.starts_with("@@"))
        .collect();
    assert_eq!(body, ["@@ -1 +1 @@", "-c1", "+c2"]);

    let branch = changes(&config, &dir, Range::Branch).unwrap();
    assert_eq!(
        paths(&branch.files),
        [
            ("a.txt", "modified"),
            ("b.txt", "modified"),
            ("c.txt", "modified"),
            ("d.txt", "added")
        ]
    );
    assert_eq!(branch.base.as_deref(), Some("main"));
    let a = diff(&config, &dir, "a.txt", Range::Branch).unwrap();
    assert!(a.text.contains("\n-a1\n+a2\n"), "{}", a.text);
    assert!(!a.cut);

    // The repo's own index is untouched: d.txt is still untracked.
    let (_, status) = git_env(&dir, &["status", "--porcelain"], &[]).unwrap();
    assert!(status.contains("?? d.txt"), "{status}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_new_turn_moves_the_mark() {
    let Some((root, dir)) = fixture("remark") else {
        return;
    };
    let config = root.join("cfg");
    mark_turn(&config, &dir).unwrap();
    assert!(changes(&config, &dir, Range::Turn)
        .unwrap()
        .files
        .is_empty());
    std::fs::remove_file(dir.join("d.txt")).unwrap();
    let turn = changes(&config, &dir, Range::Turn).unwrap();
    assert_eq!(paths(&turn.files), [("d.txt", "deleted")]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn no_mark_or_no_base_says_why() {
    let root = std::env::temp_dir().join(format!("nyx-code-range-none-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| git_env(&dir, args, &[]).unwrap().0;
    if run(&["init", "-q", "-b", "work"]) != 0 {
        return;
    }
    run(&["config", "user.email", "t@example.invalid"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "one"]);
    let config = root.join("cfg");
    assert_eq!(changes(&config, &dir, Range::Turn).unwrap_err(), NO_TURN);
    assert_eq!(changes(&config, &dir, Range::Branch).unwrap_err(), NO_BASE);
    assert!(diff(&config, &dir, "../x", Range::Turn).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn name_status_records_map_to_words() {
    let files = parse_name_status("M\0src/a.rs\0A\0new.rs\0D\0old.rs\0T\0link\0");
    assert_eq!(
        paths(&files),
        [
            ("src/a.rs", "modified"),
            ("new.rs", "added"),
            ("old.rs", "deleted"),
            ("link", "changed")
        ]
    );
}

#[test]
fn undo_puts_one_file_back_as_the_turn_found_it_and_keep_takes_it_off_the_list() {
    let Some((root, dir)) = fixture("undo-keep") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::remove_file(dir.join("b.txt")).unwrap();

    undo(&config, &dir, "c.txt").unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "c1\n");
    undo(&config, &dir, "d.txt").unwrap();
    assert!(
        !dir.join("d.txt").exists(),
        "a file the turn added is removed"
    );
    undo(&config, &dir, "b.txt").unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "b2\n",
        "a file the turn deleted comes back as the turn found it, edit and all"
    );
    assert!(changes(&config, &dir, Range::Turn)
        .unwrap()
        .files
        .is_empty());
    // The repo's own index is left alone: b.txt's edit is still unstaged.
    assert_eq!(
        git_env(&dir, &["diff", "--cached", "--name-only"], &[])
            .unwrap()
            .1
            .trim(),
        ""
    );

    std::fs::write(dir.join("c.txt"), "c3\n").unwrap();
    std::fs::write(dir.join("e.txt"), "e1\n").unwrap();
    keep(&config, &dir, "c.txt").unwrap();
    assert_eq!(
        paths(&changes(&config, &dir, Range::Turn).unwrap().files),
        [("e.txt", "added")]
    );
    undo(&config, &dir, "c.txt").unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("c.txt")).unwrap(),
        "c3\n",
        "a kept file is out of Undo's reach"
    );
    std::fs::remove_file(dir.join("e.txt")).unwrap();
    keep(&config, &dir, "e.txt").unwrap();
    assert!(changes(&config, &dir, Range::Turn)
        .unwrap()
        .files
        .is_empty());

    assert!(undo(&config, &dir, "../outside.txt").is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_and_keep_need_a_turn_mark() {
    let Some((root, dir)) = fixture("no-mark") else {
        return;
    };
    let other = root.join("other-cfg");
    assert_eq!(undo(&other, &dir, "c.txt").unwrap_err(), NO_TURN);
    assert_eq!(keep(&other, &dir, "c.txt").unwrap_err(), NO_TURN);
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "c2\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_and_keep_touch_one_file_never_a_folder_and_delete_nothing_on_a_bad_mark() {
    let Some((root, dir)) = fixture("one-file") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::create_dir(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/x.txt"), "x1\n").unwrap();
    assert_eq!(undo(&config, &dir, "src").unwrap_err(), NOT_ONE_FILE);
    assert_eq!(keep(&config, &dir, "src").unwrap_err(), NOT_ONE_FILE);
    assert_eq!(undo(&config, &dir, "./d.txt").unwrap_err(), NOT_ONE_FILE);
    assert!(dir.join("src/x.txt").exists());
    assert!(dir.join("d.txt").exists());

    save_mark(&config, &dir, "0".repeat(40)).unwrap();
    assert!(undo(&config, &dir, "d.txt").is_err());
    assert!(
        dir.join("d.txt").exists(),
        "a mark git can't read never counts as a new file"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn working_tree_reads_a_fresh_repo_with_no_index_yet() {
    let root = std::env::temp_dir().join(format!("nyx-code-range-fresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| git_env(&dir, args, &[]).unwrap().0;
    if run(&["init", "-q", "-b", "main"]) != 0 {
        return;
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    assert!(
        !dir.join(".git").join("index").is_file(),
        "a new repo has no index until the first add"
    );
    let tree = working_tree(&dir).expect("fresh repo working tree");
    let (code, listing) = git_env(&dir, &["ls-tree", "-r", "--name-only", &tree], &[]).unwrap();
    assert_eq!(code, 0);
    assert_eq!(listing.trim(), "a.txt");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corrupt_marks_json_is_preserved_and_refuses_overwrite() {
    let Some((root, dir)) = fixture("corrupt-marks") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::create_dir_all(&config).unwrap();
    let file = marks_path(&config);
    std::fs::write(&file, "{not json").unwrap();
    assert!(save_mark(&config, &dir, "1".repeat(40)).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{not json");
    let _ = std::fs::remove_dir_all(root);
}
