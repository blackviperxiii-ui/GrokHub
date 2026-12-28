use super::*;
use crate::repo;

/// The paths Undo all left as they are.
fn undo_all(config: &Path, dir: &Path) -> Result<Vec<String>, String> {
    super::undo_all(config, dir).map(|undone| undone.left)
}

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
    run(&["config", "core.autocrlf", "false"]);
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

    save_mark(
        &config,
        &dir,
        Mark {
            tree: "0".repeat(40),
            ignored: Some(Vec::new()),
            at: None,
        },
    )
    .unwrap();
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
    let mark = Mark {
        tree: "1".repeat(40),
        ignored: Some(Vec::new()),
        at: None,
    };
    assert!(save_mark(&config, &dir, mark).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{not json");
    let _ = std::fs::remove_dir_all(root);
}

/// The hunks of a file's last-turn diff, each from its `@@` line on.
fn hunks(config: &Path, dir: &Path, rel: &str) -> Vec<String> {
    let text = diff(config, dir, rel, Range::Turn).unwrap().text;
    let mut out: Vec<String> = Vec::new();
    // Not `lines()`, which would drop a CR that belongs to the file.
    for line in text.trim_end_matches('\n').split('\n') {
        if line.starts_with("@@ ") {
            out.push(line.to_string());
        } else if let Some(hunk) = out.last_mut() {
            hunk.push('\n');
            hunk.push_str(line);
        }
    }
    out
}

/// Eight copies of the same block, so a hunk's context fits in many places.
fn blocks(edited: &[usize], extra_top: &str) -> String {
    let mut out = extra_top.to_string();
    for n in 0..8 {
        let word = if edited.contains(&n) { "new" } else { "old" };
        out.push_str(&format!("{{\na\nb\nc\n{word}\nd\ne\nf\n}}\n"));
    }
    out
}

#[test]
fn rejecting_or_accepting_one_hunk_leaves_the_others() {
    let Some((root, dir)) = fixture("hunk-one") else {
        return;
    };
    let config = root.join("cfg");
    let file = dir.join("c.txt");
    let top = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    std::fs::write(&file, blocks(&[], "")).unwrap();
    mark_turn(&config, &dir).unwrap();
    // The new top shifts every later hunk by nine lines, one whole block.
    std::fs::write(&file, blocks(&[2, 5], top)).unwrap();
    let shown = hunks(&config, &dir, "c.txt");
    assert_eq!(shown.len(), 3, "{shown:#?}");

    hunk(&config, &dir, "c.txt", &shown[1], HunkChoice::Reject).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), blocks(&[5], top));

    let shown = hunks(&config, &dir, "c.txt");
    assert_eq!(shown.len(), 2, "{shown:#?}");
    hunk(&config, &dir, "c.txt", &shown[1], HunkChoice::Accept).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        blocks(&[5], top),
        "accepting changes nothing on disk"
    );
    let left = hunks(&config, &dir, "c.txt");
    assert_eq!(left.len(), 1, "{left:#?}");
    assert!(left[0].contains("+1\n+2\n+3"), "{}", left[0]);
    undo(&config, &dir, "c.txt").unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        blocks(&[5], ""),
        "the accepted hunk is out of Undo's reach"
    );
    // The repo's own index never moved.
    let (_, staged) = git_env(&dir, &["diff", "--cached", "--name-only"], &[]).unwrap();
    assert_eq!(staged, "");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_hunk_that_moved_since_it_was_shown_changes_nothing() {
    let Some((root, dir)) = fixture("hunk-stale") else {
        return;
    };
    let config = root.join("cfg");
    let shown = hunks(&config, &dir, "c.txt");
    std::fs::write(dir.join("c.txt"), "c3\n").unwrap();
    for choice in [HunkChoice::Reject, HunkChoice::Accept] {
        assert_eq!(
            hunk(&config, &dir, "c.txt", &shown[0], choice).unwrap_err(),
            HUNK_STALE
        );
    }
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "c3\n");
    assert!(hunk(&config, &dir, "../c.txt", &shown[0], HunkChoice::Reject).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_hunk_of_a_new_or_deleted_file_is_the_whole_file() {
    let Some((root, dir)) = fixture("hunk-whole") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    let new = hunks(&config, &dir, "d.txt");
    hunk(&config, &dir, "d.txt", &new[0], HunkChoice::Reject).unwrap();
    assert!(!dir.join("d.txt").exists());
    let gone = hunks(&config, &dir, "b.txt");
    hunk(&config, &dir, "b.txt", &gone[0], HunkChoice::Reject).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "b2\n");

    std::fs::write(dir.join("d.txt"), "d2\n").unwrap();
    let new = hunks(&config, &dir, "d.txt");
    hunk(&config, &dir, "d.txt", &new[0], HunkChoice::Accept).unwrap();
    assert_eq!(
        paths(&changes(&config, &dir, Range::Turn).unwrap().files),
        [("c.txt", "modified")]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_hunk_applies_in_a_file_that_is_not_utf8_whatever_the_git_config_says() {
    let Some((root, dir)) = fixture("hunk-bytes") else {
        return;
    };
    let config = root.join("cfg");
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.context", "0"),
        ("apply.whitespace", "fix"),
        ("core.autocrlf", "false"),
    ] {
        git_env(&dir, &["config", key, value], &[]).unwrap();
    }
    let file = dir.join("latin.txt");
    let body = |first: &str, last: &str| {
        let mut out = format!("{first}\r\n").into_bytes();
        out.extend_from_slice(b"caf\xe9 \r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n");
        out.extend_from_slice(last.as_bytes());
        out
    };
    std::fs::write(&file, body("one", "end")).unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::write(&file, body("ONE", "END")).unwrap();
    let shown = hunks(&config, &dir, "latin.txt");
    assert_eq!(shown.len(), 2, "{shown:#?}");
    hunk(&config, &dir, "latin.txt", &shown[0], HunkChoice::Reject).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), body("one", "END"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_project_in_a_subfolder_shows_and_undoes_only_its_own_files() {
    let Some((root, dir)) = fixture("subfolder") else {
        return;
    };
    let config = root.join("cfg");
    let app = dir.join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("x.txt"), "x1\n").unwrap();
    mark_turn(&config, &app).unwrap();
    std::fs::write(app.join("x.txt"), "x2\n").unwrap();
    std::fs::write(dir.join("a.txt"), "outside\n").unwrap();
    git_env(&dir, &["add", "a.txt"], &[]).unwrap();
    let listed = changes(&config, &app, Range::Turn).unwrap();
    assert_eq!(paths(&listed.files), [("app/x.txt", "modified")]);

    let shown = hunks(&config, &app, "app/x.txt");
    assert_eq!(shown, ["@@ -1 +1 @@\n-x1\n+x2"]);
    hunk(&config, &app, "app/x.txt", &shown[0], HunkChoice::Reject).unwrap();
    assert_eq!(std::fs::read_to_string(app.join("x.txt")).unwrap(), "x1\n");

    std::fs::write(app.join("x.txt"), "x3\n").unwrap();
    assert_eq!(undo_all(&config, &app).unwrap(), [""; 0]);
    assert_eq!(std::fs::read_to_string(app.join("x.txt")).unwrap(), "x1\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "outside\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_all_puts_the_whole_turn_back_past_the_listing_cap() {
    let Some((root, dir)) = fixture("undo-all") else {
        return;
    };
    let config = root.join("cfg");
    let many = FILES_CAP + 5;
    std::fs::create_dir(dir.join("many")).unwrap();
    for n in 0..many {
        std::fs::write(dir.join(format!("many/{n}.txt")), "before\n").unwrap();
    }
    std::fs::create_dir(dir.join("folder")).unwrap();
    std::fs::write(dir.join("folder/in.txt"), "in\n").unwrap();
    std::fs::write(dir.join("plain"), "plain\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    let marked = working_tree(&dir).unwrap();

    for n in 0..many {
        std::fs::write(dir.join(format!("many/{n}.txt")), "after!\n").unwrap();
    }
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    std::fs::write(dir.join("[new].txt"), "new\n").unwrap();
    // A folder became a file, and a file a folder.
    std::fs::remove_dir_all(dir.join("folder")).unwrap();
    std::fs::write(dir.join("folder"), "now a file\n").unwrap();
    std::fs::remove_file(dir.join("plain")).unwrap();
    std::fs::create_dir(dir.join("plain")).unwrap();
    std::fs::write(dir.join("plain/deep.txt"), "deep\n").unwrap();
    assert!(changes(&config, &dir, Range::Turn).unwrap().more);

    assert_eq!(undo_all(&config, &dir).unwrap(), [""; 0]);
    assert_eq!(working_tree(&dir).unwrap(), marked);
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "b2\n",
        "an edit from before the turn stays"
    );
    assert!(
        dir.join("skip.log").exists(),
        "ignored files are left alone"
    );
    assert_eq!(
        undo_all(&root.join("other-cfg"), &dir).unwrap_err(),
        NO_TURN
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_file_ignored_when_the_turn_began_is_never_deleted() {
    let Some((root, dir)) = fixture("was-ignored") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::write(dir.join(".gitignore"), "skip.log\n.env\ncache/\n").unwrap();
    std::fs::write(dir.join(".env"), "mine\n").unwrap();
    std::fs::create_dir(dir.join("cache")).unwrap();
    std::fs::write(dir.join("cache/kept.txt"), "mine\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    // The turn drops the rules, so the old files look new.
    std::fs::write(dir.join(".gitignore"), "skip.log\n").unwrap();
    std::fs::write(dir.join("made.txt"), "by the turn\n").unwrap();

    assert_eq!(undo(&config, &dir, ".env").unwrap_err(), MAY_PREDATE);
    let shown = hunks(&config, &dir, ".env");
    assert_eq!(
        hunk(&config, &dir, ".env", &shown[0], HunkChoice::Reject).unwrap_err(),
        MAY_PREDATE
    );
    // Keeping another file must not forget what was ignored.
    keep(&config, &dir, ".gitignore").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), [".env", "cache/kept.txt"]);
    for file in [".env", "cache/kept.txt"] {
        assert_eq!(std::fs::read_to_string(dir.join(file)).unwrap(), "mine\n");
    }
    assert!(!dir.join("made.txt").exists());

    // A mark saved before the ignored files were kept: nothing new is deleted.
    let tree = working_tree(&dir).unwrap();
    let old = BTreeMap::from([(key(&dir), tree)]);
    std::fs::write(marks_path(&config), serde_json::to_string(&old).unwrap()).unwrap();
    std::fs::write(dir.join("c.txt"), "c9\n").unwrap();
    std::fs::write(dir.join("later.txt"), "later\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["later.txt"]);
    assert!(dir.join("later.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn relative_diff_paths_in_the_git_config_never_reach_a_file_outside_the_project() {
    let Some((root, dir)) = fixture("relative") else {
        return;
    };
    let config = root.join("cfg");
    git_env(&dir, &["config", "diff.relative", "true"], &[]).unwrap();
    let app = dir.join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("x.txt"), "x1\n").unwrap();
    mark_turn(&config, &app).unwrap();
    // The same name as a file at the top level.
    std::fs::write(app.join("a.txt"), "new\n").unwrap();
    assert_eq!(
        paths(&changes(&config, &app, Range::Turn).unwrap().files),
        [("app/a.txt", "added")]
    );
    assert_eq!(undo_all(&config, &app).unwrap(), [""; 0]);
    assert!(!app.join("a.txt").exists());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a2\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_all_names_a_repository_inside_this_one_and_still_puts_the_rest_back() {
    let Some((root, dir)) = fixture("nested") else {
        return;
    };
    let config = root.join("cfg");
    let lib = dir.join("lib");
    std::fs::create_dir(&lib).unwrap();
    std::fs::write(lib.join("in.txt"), "in\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "one",
        ],
    ] {
        assert_eq!(git_env(&lib, args, &[]).unwrap().0, 0);
    }
    std::fs::write(dir.join("zz.txt"), "z\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["lib"]);
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "c1\n");
    assert!(!dir.join("d.txt").exists() && !dir.join("zz.txt").exists());
    assert!(lib.join("in.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn autocrlf_never_rewrites_the_line_endings_of_an_lf_file() {
    let Some((root, dir)) = fixture("autocrlf") else {
        return;
    };
    let config = root.join("cfg");
    git_env(&dir, &["config", "core.autocrlf", "true"], &[]).unwrap();
    let (lf, crlf) = (dir.join("c.txt"), dir.join("crlf.txt"));
    let dos = |s: String| s.replace('\n', "\r\n");
    std::fs::write(&lf, blocks(&[], "")).unwrap();
    std::fs::write(&crlf, dos(blocks(&[], ""))).unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::write(&lf, blocks(&[1, 6], "")).unwrap();
    std::fs::write(&crlf, dos(blocks(&[1, 6], ""))).unwrap();
    for rel in ["c.txt", "crlf.txt"] {
        let shown = hunks(&config, &dir, rel);
        assert_eq!(shown.len(), 2, "{shown:#?}");
        hunk(&config, &dir, rel, &shown[0], HunkChoice::Reject).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&lf).unwrap(), blocks(&[6], ""));
    assert_eq!(
        std::fs::read_to_string(&crlf).unwrap(),
        dos(blocks(&[6], ""))
    );
    assert_eq!(undo_all(&config, &dir).unwrap(), [""; 0]);
    assert_eq!(std::fs::read_to_string(&lf).unwrap(), blocks(&[], ""));
    assert_eq!(
        std::fs::read_to_string(&crlf).unwrap(),
        dos(blocks(&[], ""))
    );
    std::fs::write(&lf, blocks(&[3], "")).unwrap();
    undo(&config, &dir, "c.txt").unwrap();
    assert_eq!(std::fs::read_to_string(&lf).unwrap(), blocks(&[], ""));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn undo_all_names_a_file_it_cannot_name_to_git_and_still_puts_the_rest_back() {
    use std::os::unix::ffi::OsStrExt;
    let Some((root, dir)) = fixture("odd-name") else {
        return;
    };
    let config = root.join("cfg");
    let odd = dir.join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
    std::fs::write(&odd, "1\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::write(&odd, "2\n").unwrap();
    std::fs::write(dir.join("a.txt"), "a3\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["caf\u{fffd}.txt"]);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a2\n");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn a_new_file_with_an_odd_name_never_costs_the_file_its_name_reads_as() {
    use std::os::unix::ffi::OsStrExt;
    let Some((root, dir)) = fixture("odd-twin") else {
        return;
    };
    let config = root.join("cfg");
    let twin = dir.join("new\u{fffd}.txt");
    std::fs::write(&twin, "there before\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    let odd = dir.join(std::ffi::OsStr::from_bytes(b"new\xff.txt"));
    std::fs::write(&odd, "the turn's\n").unwrap();
    std::fs::write(dir.join("a.txt"), "a3\n").unwrap();

    assert_eq!(undo(&config, &dir, "new\u{fffd}.txt"), Err(ODD_NAME.into()));
    assert_eq!(undo_all(&config, &dir).unwrap(), ["new\u{fffd}.txt"]);
    assert_eq!(read(&twin), "there before\n");
    assert_eq!(read(&odd), "the turn's\n");
    assert_eq!(read(&dir.join("a.txt")), "a2\n");
    let _ = std::fs::remove_dir_all(root);
}

/// Write `path` as if long before the turn.
fn write_old(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(long_ago).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| format!("{}: {e}", path.display()))
}

/// A repository at `dir` with `f` committed as "one".
fn repo_inside(dir: &Path, f: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(f), "one\n").unwrap();
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-qm",
        "one",
    ];
    for args in [&["init", "-q"][..], &["add", "-A"], &commit] {
        assert_eq!(git_env(dir, args, &[]).unwrap().0, 0);
    }
}

#[test]
fn files_of_a_repository_inside_this_one_outlive_its_git_folder() {
    let Some((root, dir)) = fixture("vendored") else {
        return;
    };
    let config = root.join("cfg");
    let vendor = dir.join("vendor");
    repo_inside(&vendor, "a.txt");
    std::fs::write(vendor.join("wip.txt"), "wip\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::remove_dir_all(vendor.join(".git")).unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();

    assert_eq!(
        undo(&config, &dir, "vendor/wip.txt"),
        Err(MAY_PREDATE.into())
    );
    let left = undo_all(&config, &dir).unwrap();
    assert!(left.contains(&"vendor/wip.txt".to_string()), "{left:?}");
    assert_eq!(read(&vendor.join("a.txt")), "one\n");
    assert_eq!(read(&vendor.join("wip.txt")), "wip\n");
    assert!(!dir.join("new.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_ignored_file_the_turn_moved_is_never_deleted_or_written_over() {
    let Some((root, dir)) = fixture("moved") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::write(dir.join(".gitignore"), "skip.log\ndata/\n").unwrap();
    std::fs::create_dir(dir.join("data")).unwrap();
    write_old(&dir.join("data/only"), "only copy\n");
    write_old(&dir.join("data/one"), "one of many\n");
    write_old(&dir.join("data/two"), "stays\n");
    mark_turn(&config, &dir).unwrap();
    std::fs::rename(dir.join("data/only"), dir.join("shown.txt")).unwrap();
    std::fs::rename(dir.join("data/one"), dir.join("a.txt")).unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();

    for rel in ["shown.txt", "a.txt"] {
        assert_eq!(undo(&config, &dir, rel), Err(MAY_PREDATE.into()));
        let shown = hunks(&config, &dir, rel).remove(0);
        assert_eq!(
            hunk(&config, &dir, rel, &shown, HunkChoice::Reject),
            Err(MAY_PREDATE.into())
        );
    }
    assert_eq!(undo_all(&config, &dir).unwrap(), ["a.txt", "shown.txt"]);
    assert_eq!(read(&dir.join("shown.txt")), "only copy\n");
    assert_eq!(read(&dir.join("a.txt")), "one of many\n");
    assert!(!dir.join("new.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_file_the_turn_renamed_goes_back_to_its_old_name() {
    let Some((root, dir)) = fixture("renamed") else {
        return;
    };
    let config = root.join("cfg");
    write_old(&dir.join("b.txt"), "b3\n");
    mark_turn(&config, &dir).unwrap();
    std::fs::rename(dir.join("b.txt"), dir.join("e.txt")).unwrap();
    assert_eq!(undo_all(&config, &dir), Ok(vec![]));
    assert_eq!(read(&dir.join("b.txt")), "b3\n");
    assert!(!dir.join("e.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_folder_standing_where_a_file_was_goes_only_when_nothing_else_is_in_it() {
    let Some((root, dir)) = fixture("folder") else {
        return;
    };
    let config = root.join("cfg");
    mark_turn(&config, &dir).unwrap();
    for f in ["a.txt", "b.txt"] {
        std::fs::remove_file(dir.join(f)).unwrap();
        std::fs::create_dir_all(dir.join(f).join("deep")).unwrap();
        std::fs::write(dir.join(f).join("deep/new"), "n\n").unwrap();
    }
    std::fs::write(dir.join("b.txt/skip.log"), "ignored\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["b.txt"]);
    assert_eq!(read(&dir.join("a.txt")), "a2\n");
    assert_eq!(read(&dir.join("b.txt/skip.log")), "ignored\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_all_keeps_uncommitted_edits_inside_a_submodule() {
    let Some((root, dir)) = fixture("submodule") else {
        return;
    };
    let config = root.join("cfg");
    let origin = root.join("origin");
    repo_inside(&origin, "f");
    let from = origin.to_string_lossy().into_owned();
    for args in [
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            &from,
            "sm",
        ][..],
        &["config", "submodule.recurse", "true"],
    ] {
        assert_eq!(git_env(&dir, args, &[]).unwrap().0, 0);
    }
    let sm = dir.join("sm");
    std::fs::write(sm.join("f"), "edited before the turn\n").unwrap();
    mark_turn(&config, &dir).unwrap();
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "two",
    ];
    assert_eq!(git_env(&sm, &commit, &[]).unwrap().0, 0);
    std::fs::write(dir.join("c.txt"), "c3\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["sm"]);
    assert_eq!(read(&sm.join("f")), "edited before the turn\n");
    assert_eq!(read(&dir.join("c.txt")), "c2\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_turn_that_cannot_be_marked_leaves_no_older_mark_to_undo_to() {
    let Some((root, dir)) = fixture("unmarked") else {
        return;
    };
    let config = root.join("cfg");
    // git can't add a repository that has no commit.
    let bare = dir.join("bare");
    std::fs::create_dir(&bare).unwrap();
    assert_eq!(git_env(&bare, &["init", "-q"], &[]).unwrap().0, 0);
    std::fs::write(bare.join("x"), "x\n").unwrap();
    assert_eq!(mark_turn(&config, &dir), Err(NO_TREE.into()));
    std::fs::remove_dir_all(&bare).unwrap();
    assert_eq!(undo_all(&config, &dir), Err(NO_TURN.into()));
    assert_eq!(read(&dir.join("d.txt")), "d1\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_all_never_reaches_into_a_repository_inside_this_one() {
    let Some((root, dir)) = fixture("packed") else {
        return;
    };
    let config = root.join("cfg");
    let (vendor, gone) = (dir.join("vendor"), dir.join("gone"));
    repo_inside(&vendor, "a.txt");
    repo_inside(&gone, "a.txt");
    std::fs::create_dir_all(vendor.join("logs/empty")).unwrap();
    mark_turn(&config, &dir).unwrap();
    std::fs::write(vendor.join("a.txt"), "two\n").unwrap();
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-qam",
        "two",
    ];
    // Packed refs leave only empty folders under `.git/refs`.
    for args in [&commit[..], &["pack-refs", "--all", "--prune"]] {
        assert_eq!(git_env(&vendor, args, &[]).unwrap().0, 0);
    }
    std::fs::remove_dir_all(&gone).unwrap();
    git_env(&dir, &["config", "diff.ignoreSubmodules", "all"], &[]).unwrap();
    std::fs::write(dir.join("c.txt"), "c3\n").unwrap();

    assert_eq!(undo_all(&config, &dir).unwrap(), ["gone", "vendor"]);
    let git_dir = git_env(&vendor, &["rev-parse", "--git-dir"], &[]).unwrap();
    assert_eq!((git_dir.0, git_dir.1.trim()), (0, ".git"));
    assert!(vendor.join("logs/empty").is_dir());
    assert_eq!(read(&dir.join("c.txt")), "c2\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_renamed_file_stays_when_its_old_name_cannot_be_put_back() {
    let Some((root, dir)) = fixture("blocked") else {
        return;
    };
    let config = root.join("cfg");
    mark_turn(&config, &dir).unwrap();
    std::fs::rename(dir.join("b.txt"), dir.join("t")).unwrap();
    std::fs::create_dir(dir.join("b.txt")).unwrap();
    std::fs::rename(dir.join("t"), dir.join("b.txt/main")).unwrap();
    std::fs::write(dir.join("b.txt/skip.log"), "ignored\n").unwrap();
    assert_eq!(undo_all(&config, &dir).unwrap(), ["b.txt", "b.txt/main"]);
    assert_eq!(read(&dir.join("b.txt/main")), "b2\n");
    let _ = std::fs::remove_dir_all(root);
}

/// Undos kept under `config`, oldest first.
fn undone(config: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(config.join("code-undone"));
    let mut all: Vec<PathBuf> = all
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().path())
        .collect();
    all.sort();
    all
}

#[test]
fn an_undo_keeps_every_file_it_removes_or_writes_over() {
    let Some((root, dir)) = fixture("kept") else {
        return;
    };
    let config = root.join("cfg");
    mark_turn(&config, &dir).unwrap();
    // The turn backs up an ignored file, then writes over it.
    std::fs::create_dir(dir.join("bak")).unwrap();
    std::fs::write(dir.join("bak/skip.txt"), "ignored\n").unwrap();
    std::fs::write(dir.join("skip.log"), "the turn's\n").unwrap();
    std::fs::write(dir.join("a.txt"), "a3\n").unwrap();
    std::fs::remove_file(dir.join("b.txt")).unwrap();

    let all = super::undo_all(&config, &dir).unwrap();
    assert_eq!(all.left, [""; 0]);
    assert!(!dir.join("bak/skip.txt").exists());
    let kept = all.kept.unwrap();
    assert_eq!(read(&kept.join("bak/skip.txt")), "ignored\n");
    assert_eq!(read(&kept.join("a.txt")), "a3\n");
    assert!(!kept.join("b.txt").exists());

    std::fs::write(dir.join("a.txt"), "a4\n").unwrap();
    undo(&config, &dir, "a.txt").unwrap();
    std::fs::write(dir.join("a.txt"), "a5\n").unwrap();
    let shown = hunks(&config, &dir, "a.txt").remove(0);
    hunk(&config, &dir, "a.txt", &shown, HunkChoice::Reject).unwrap();
    assert_eq!(read(&dir.join("a.txt")), "a2\n");
    let all = undone(&config);
    assert_eq!(all.len(), 3);
    assert_eq!(read(&all[1].join("a.txt")), "a4\n");
    assert_eq!(read(&all[2].join("a.txt")), "a5\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn nothing_is_undone_when_the_files_cannot_be_kept() {
    let Some((root, dir)) = fixture("unkept") else {
        return;
    };
    let config = root.join("cfg");
    std::fs::write(config.join("code-undone"), "in the way").unwrap();
    let shown = hunks(&config, &dir, "c.txt").remove(0);
    let refused = [
        undo_all(&config, &dir).map(|_| ()),
        undo(&config, &dir, "c.txt"),
        undo(&config, &dir, "d.txt"),
        hunk(&config, &dir, "c.txt", &shown, HunkChoice::Reject),
    ];
    for result in refused {
        assert_eq!(result, Err(NOT_KEPT.into()));
    }
    assert_eq!(read(&dir.join("c.txt")), "c2\n");
    assert_eq!(read(&dir.join("d.txt")), "d1\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_undo_is_dropped_only_past_the_newest_and_a_week() {
    let Some((root, dir)) = fixture("pruned") else {
        return;
    };
    let config = root.join("cfg");
    // Two old ones, then 49 dated ahead of the clock.
    for at in (0..2u64).chain(9_000_000_000_000..9_000_000_000_049) {
        let old = config
            .join("code-undone")
            .join(format!("{at:013}-000000-1"));
        std::fs::create_dir_all(old).unwrap();
    }
    let kept = super::undo_all(&config, &dir).unwrap().kept.unwrap();
    let all = undone(&config);
    assert_eq!(all.len(), 50);
    assert_eq!(all[0], kept);
    assert_eq!(read(&kept.join("d.txt")), "d1\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_undo_that_cannot_look_again_says_where_the_files_are() {
    let Some((root, dir)) = fixture("unlisted") else {
        return;
    };
    let config = root.join("cfg");
    // git refuses to add a repository with no commit; this one is ignored
    // only until the undo takes the turn's rule away.
    let empty = dir.join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert_eq!(git_env(&empty, &["init", "-q"], &[]).unwrap().0, 0);
    std::fs::write(empty.join("x"), "x\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "skip.log\nempty/\n").unwrap();
    let said = undo_all(&config, &dir).unwrap_err();
    let kept = undone(&config).remove(0);
    assert!(said.contains(&*kept.to_string_lossy()), "{said}");
    assert_eq!(read(&kept.join("d.txt")), "d1\n");
    let _ = std::fs::remove_dir_all(root);
}
