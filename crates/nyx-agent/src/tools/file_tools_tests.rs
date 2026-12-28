//! `apply_patch`, `multi_edit`, `delete_file` and `rename_path` as the agent
//! calls them: through [`dispatch`], on real files.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{dispatch, ToolCtx, ToolErrorKind, ToolOutput};
use crate::file_checkpoint;

struct Desk {
    dir: tempfile::TempDir,
    _config: crate::perm::ConfigGuard,
    chat: String,
}

impl Desk {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("cfg")).unwrap();
        std::fs::create_dir(dir.path().join("ws")).unwrap();
        let desk = Self {
            _config: crate::perm::ConfigGuard::set(dir.path().join("cfg")),
            chat: format!("file-tools-{}", dir.path().display()),
            dir,
        };
        for (name, text) in files {
            desk.put(name, text);
        }
        desk
    }

    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn put(&self, name: &str, text: &str) {
        let path = self.ws().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn call(&self, tool: &str, args: Value) -> ToolOutput {
        let ws = self.ws();
        let ctx = ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&self.chat),
            live: None,
        };
        dispatch(&ctx, tool, &args.to_string())
    }

    fn ok(&self, tool: &str, args: Value) -> String {
        let out = self.call(tool, args);
        assert!(!out.failed, "{}", out.text);
        out.text
    }

    fn fails(&self, tool: &str, args: Value) -> ToolOutput {
        let out = self.call(tool, args);
        assert!(out.failed, "{}", out.text);
        out
    }

    fn patch(&self, patch: &str) -> String {
        self.ok("apply_patch", json!({ "patch": patch }))
    }

    /// Every file under the workspace with its text, sorted.
    fn files(&self) -> Vec<(String, String)> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
            for ent in std::fs::read_dir(dir).unwrap() {
                let path = ent.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let name = path.strip_prefix(root).unwrap().to_string_lossy();
                    let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                    out.push((name.replace('\\', "/"), text));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.ws(), &self.ws(), &mut out);
        out.sort();
        out
    }

    fn holds(&self, want: &[(&str, &str)]) {
        let want: Vec<(String, String)> = want
            .iter()
            .map(|(name, text)| (name.to_string(), text.to_string()))
            .collect();
        assert_eq!(self.files(), want);
    }

    fn undo(&self, step: Option<u64>) -> String {
        file_checkpoint::restore_step(&self.chat, step.unwrap()).unwrap()
    }
}

const THREE_PARTS: &str = "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+2\n*** Add File: sub/new.txt\n+hello\n*** Delete File: old.txt\n*** End Patch\n";

#[test]
fn a_patch_changes_adds_and_deletes_and_one_undo_brings_it_all_back() {
    let desk = Desk::new(&[("a.txt", "one\ntwo\nthree\n"), ("old.txt", "bye\n")]);
    let step = file_checkpoint::begin_step(&desk.chat);
    let out = desk.patch(THREE_PARTS);
    desk.holds(&[("a.txt", "one\n2\nthree\n"), ("sub/new.txt", "hello\n")]);
    assert_eq!(
        out,
        "patch applied\nupdated a.txt\n1|one\n2|2\n3|three\nadded sub/new.txt\ndeleted old.txt\n"
    );
    desk.undo(step);
    desk.holds(&[("a.txt", "one\ntwo\nthree\n"), ("old.txt", "bye\n")]);
}

#[test]
fn a_real_git_diff_applies() {
    let desk = Desk::new(&[("src/a.rs", "fn a() {}\nfn b() {}\n"), ("x.txt", "x\n")]);
    desk.patch(
        "diff --git a/src/a.rs b/src/a.rs\nindex 1111111..2222222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn b() { a() }\n+fn c() {}\ndiff --git a/x.txt b/y/x.txt\nsimilarity index 50%\nrename from x.txt\nrename to y/x.txt\n--- a/x.txt\n+++ b/y/x.txt\n@@ -1 +1 @@\n-x\n+y\n",
    );
    desk.holds(&[
        ("src/a.rs", "fn a() {}\nfn b() { a() }\nfn c() {}\n"),
        ("y/x.txt", "y\n"),
    ]);
}

#[test]
fn one_part_that_does_not_fit_leaves_every_file_alone() {
    let before = [("a.txt", "one\ntwo\n"), ("b.txt", "b\n")];
    for last in [
        "*** Update File: b.txt\n@@\n-not there\n+x",
        "*** Update File: missing.txt\n@@\n-a\n+b",
        "*** Delete File: missing.txt",
        "*** Add File: b.txt\n+x",
        "*** Update File: b.txt\n*** Move to: a.txt\n@@\n-b\n+c",
        "*** Delete File: a.txt",
    ] {
        let desk = Desk::new(&before);
        let patch = format!(
            "*** Begin Patch\n*** Add File: n/new.txt\n+n\n*** Update File: a.txt\n@@\n-two\n+2\n{last}\n*** End Patch"
        );
        let out = desk.fails("apply_patch", json!({ "patch": patch }));
        desk.holds(&before);
        assert!(!desk.ws().join("n").exists(), "{last}: {}", out.text);
    }
}

#[test]
fn a_miss_shows_the_closest_lines_and_fuzz_is_never_tried_unasked() {
    let desk = Desk::new(&[("a.txt", "one\ntwo\nthree\nfour\n")]);
    let patch =
        "*** Begin Patch\n*** Update File: a.txt\n ONE\n two\n-three\n+3\n four\n*** End Patch";
    let out = desk.fails("apply_patch", json!({ "patch": patch }));
    assert_eq!(out.error_kind, Some(ToolErrorKind::StaleOrConflict));
    assert!(
        out.text.contains("1|one\n2|two\n3|three\n4|four"),
        "{}",
        out.text
    );
    desk.holds(&[("a.txt", "one\ntwo\nthree\nfour\n")]);
    for fuzz in [json!(4), json!("1"), json!(1.5), json!(true)] {
        let out = desk.fails("apply_patch", json!({ "patch": patch, "fuzz": fuzz }));
        assert_eq!(
            out.error_kind,
            Some(ToolErrorKind::BadArguments),
            "{}",
            out.text
        );
    }
    let out = desk.ok("apply_patch", json!({ "patch": patch, "fuzz": 1 }));
    assert!(out.contains("updated a.txt (hunk 1 used fuzz 1)"), "{out}");
    desk.holds(&[("a.txt", "one\ntwo\n3\nfour\n")]);
}

#[test]
fn two_updates_of_one_file_add_up() {
    let desk = Desk::new(&[("a.txt", "1\n2\n3\n")]);
    let step = file_checkpoint::begin_step(&desk.chat);
    let out = desk.patch(
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-3\n+three\n*** Update File: a.txt\n@@\n-1\n+0\n+one\n*** End Patch",
    );
    desk.holds(&[("a.txt", "0\none\n2\nthree\n")]);
    assert_eq!(
        out,
        "patch applied\nupdated a.txt\n1|0\n2|one\n3|2\n4|three\n"
    );
    desk.undo(step);
    desk.holds(&[("a.txt", "1\n2\n3\n")]);
}

#[test]
fn a_file_that_changed_since_it_was_read_is_refused_by_every_tool() {
    let desk = Desk::new(&[("a.txt", "one\n")]);
    desk.ok("read_file", json!({"target_file": "a.txt"}));
    desk.put("a.txt", "one\ntheirs\n");
    for (tool, args) in [
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** End Patch"}),
        ),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Delete File: a.txt\n*** End Patch"}),
        ),
        (
            "multi_edit",
            json!({"file_path": "a.txt", "edits": [{"old_string": "one", "new_string": "1"}]}),
        ),
        ("delete_file", json!({"path": "a.txt"})),
        ("rename_path", json!({"from": "a.txt", "to": "b.txt"})),
    ] {
        let out = desk.fails(tool, args);
        assert_eq!(
            out.error_kind,
            Some(ToolErrorKind::StaleOrConflict),
            "{tool}"
        );
        assert!(super::seen::is_refusal(&out.text), "{tool}: {}", out.text);
        assert!(
            out.text.contains("a.txt changed since") && !out.text.contains("a.txt: a.txt"),
            "{tool}: {}",
            out.text
        );
        desk.holds(&[("a.txt", "one\ntheirs\n")]);
    }
}

#[test]
fn multi_edit_makes_each_edit_on_the_text_before_it() {
    let desk = Desk::new(&[("a.txt", "a\r\nb\r\nc\r\n")]);
    let step = file_checkpoint::begin_step(&desk.chat);
    let out = desk.ok(
        "multi_edit",
        json!({"file_path": "a.txt", "edits": [
            {"old_string": "c\n", "new_string": "see\n"},
            {"old_string": "a\n", "new_string": "x\nb\n"},
            {"old_string": "b", "new_string": "B", "replace_all": true},
        ]}),
    );
    desk.holds(&[("a.txt", "x\r\nB\r\nB\r\nsee\r\n")]);
    assert_eq!(
        out,
        "made 3 edits (4 replacements) in a.txt\n1|x\n2|B\n3|B\n4|see\n"
    );
    desk.undo(step);
    desk.holds(&[("a.txt", "a\r\nb\r\nc\r\n")]);
}

#[test]
fn multi_edit_changes_nothing_when_a_later_edit_fails() {
    let desk = Desk::new(&[("a.txt", "a\nb\nb\n")]);
    for (edit, why) in [
        (
            json!({"old_string": "gone", "new_string": "x"}),
            "not found",
        ),
        (
            json!({"old_string": "b", "new_string": "x"}),
            "multiple times",
        ),
        // The first edit already took it.
        (json!({"old_string": "a", "new_string": "x"}), "not found"),
        (
            json!({"old_string": "", "new_string": "x"}),
            "must not be empty",
        ),
        (json!({"old_string": "b"}), "new_string is required"),
    ] {
        let out = desk.fails(
            "multi_edit",
            json!({"file_path": "a.txt", "edits": [{"old_string": "a", "new_string": "z"}, edit]}),
        );
        assert!(out.text.contains("edit 2 of 2"), "{}", out.text);
        assert!(out.text.contains(why), "{}", out.text);
        desk.holds(&[("a.txt", "a\nb\nb\n")]);
    }
    desk.fails("multi_edit", json!({"file_path": "a.txt", "edits": []}));
}

#[cfg(unix)]
#[test]
fn an_undone_delete_brings_back_the_bytes_and_the_mode() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new(&[("run.sh", "#!/bin/sh\n")]);
    let path = desk.ws().join("run.sh");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let step = file_checkpoint::begin_step(&desk.chat);
    assert_eq!(
        desk.ok("delete_file", json!({"path": "run.sh"})),
        "deleted run.sh"
    );
    desk.holds(&[]);
    desk.undo(step);
    desk.holds(&[("run.sh", "#!/bin/sh\n")]);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

#[test]
fn a_rename_makes_folders_and_its_undo_can_be_undone() {
    let desk = Desk::new(&[("a.bin", "a\n")]);
    std::fs::write(desk.ws().join("a.bin"), [0xff, 0x00, 0xfe]).unwrap();
    let step = file_checkpoint::begin_step(&desk.chat);
    assert_eq!(
        desk.ok("rename_path", json!({"from": "a.bin", "to": "x/y/b.bin"})),
        "renamed a.bin to x/y/b.bin"
    );
    let bytes = |name: &str| std::fs::read(desk.ws().join(name)).ok();
    assert_eq!(bytes("a.bin"), None);
    assert_eq!(bytes("x/y/b.bin"), Some(vec![0xff, 0x00, 0xfe]));
    let said = desk.undo(step);
    assert_eq!(bytes("a.bin"), Some(vec![0xff, 0x00, 0xfe]));
    assert_eq!(bytes("x/y/b.bin"), None);
    let again = said.rsplit_once("/rewind step ").unwrap().1;
    desk.undo(again.trim_end_matches('.').parse().ok());
    assert_eq!(bytes("a.bin"), None);
    assert_eq!(bytes("x/y/b.bin"), Some(vec![0xff, 0x00, 0xfe]));
}

#[test]
fn delete_and_rename_refuse_folders_missing_files_and_taken_names() {
    let before = [("a.txt", "a\n"), ("b.txt", "b\n"), ("dir/c.txt", "c\n")];
    let desk = Desk::new(&before);
    for (tool, args, why) in [
        ("delete_file", json!({"path": "dir"}), "is a folder"),
        ("delete_file", json!({"path": "gone.txt"}), "file not found"),
        ("delete_file", json!({}), "path is required"),
        (
            "rename_path",
            json!({"from": "dir", "to": "d2"}),
            "is a folder",
        ),
        (
            "rename_path",
            json!({"from": "a.txt", "to": "dir"}),
            "is a folder",
        ),
        (
            "rename_path",
            json!({"from": "a.txt", "to": "new/"}),
            "is a folder",
        ),
        (
            "rename_path",
            json!({"from": "a.txt", "to": "b.txt"}),
            "already exists",
        ),
        (
            "rename_path",
            json!({"from": "a.txt", "to": "./a.txt"}),
            "are the same file on this disk",
        ),
        (
            "rename_path",
            json!({"from": "gone.txt", "to": "z.txt"}),
            "file not found",
        ),
        ("rename_path", json!({"from": "a.txt"}), "are required"),
    ] {
        let out = desk.fails(tool, args.clone());
        assert!(out.text.contains(why), "{tool} {args}: {}", out.text);
        desk.holds(&before);
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_never_deleted_or_renamed_through() {
    let desk = Desk::new(&[("real.txt", "keep\n")]);
    let link = desk.ws().join("link.txt");
    std::os::unix::fs::symlink("real.txt", &link).unwrap();
    for (tool, args) in [
        ("delete_file", json!({"path": "link.txt"})),
        ("rename_path", json!({"from": "link.txt", "to": "b.txt"})),
        ("rename_path", json!({"from": "real.txt", "to": "link.txt"})),
        (
            "apply_patch",
            json!({"patch": "*** Begin Patch\n*** Delete File: link.txt\n*** End Patch"}),
        ),
    ] {
        let out = desk.fails(tool, args);
        assert!(out.text.contains("is a link"), "{tool}: {}", out.text);
        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_to_string(desk.ws().join("real.txt")).unwrap(),
            "keep\n"
        );
    }
}

#[test]
fn a_deleted_file_is_forgotten_and_a_renamed_one_is_still_known() {
    let desk = Desk::new(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
    desk.ok("read_file", json!({"target_file": "a.txt"}));
    desk.ok("read_file", json!({"target_file": "b.txt"}));
    desk.ok("delete_file", json!({"path": "a.txt"}));
    // Another program makes a new file there: this chat never read it, so
    // what it saw of the old one refuses nothing.
    desk.put("a.txt", "other\n");
    desk.ok(
        "search_replace",
        json!({"file_path": "a.txt", "old_string": "other", "new_string": "mine"}),
    );
    desk.ok("rename_path", json!({"from": "b.txt", "to": "c.txt"}));
    desk.put("c.txt", "theirs\n");
    let out = desk.fails("write", json!({"path": "c.txt", "content": "x"}));
    assert!(super::seen::is_refusal(&out.text), "{}", out.text);
    desk.holds(&[("a.txt", "mine\n"), ("c.txt", "theirs\n")]);
}

#[test]
fn files_only_the_person_changes_are_refused_under_any_tool() {
    let desk = Desk::new(&[("a.txt", "a\n")]);
    let marks = ".grokhub/tainted-files";
    desk.put(marks, "a.txt\n");
    for (tool, args) in [
        ("delete_file", json!({"path": marks})),
        ("rename_path", json!({"from": marks, "to": "z"})),
        (
            "rename_path",
            json!({"from": "a.txt", "to": "x/.grokhub/tainted-files"}),
        ),
        (
            "multi_edit",
            json!({"file_path": marks, "edits": [{"old_string": "a", "new_string": "b"}]}),
        ),
        (
            "apply_patch",
            json!({"patch": format!("*** Begin Patch\n*** Update File: {marks}\n-a.txt\n+b\n*** End Patch")}),
        ),
    ] {
        let out = desk.fails(tool, args);
        assert!(
            out.text.contains("stored-text marks"),
            "{tool}: {}",
            out.text
        );
        desk.holds(&[(marks, "a.txt\n"), ("a.txt", "a\n")]);
    }
}

#[test]
fn a_rename_takes_the_outside_text_mark_along() {
    let desk = Desk::new(&[("page.md", "text\n")]);
    desk.put(".grokhub/tainted-files", "page.md\n");
    desk.ok("rename_path", json!({"from": "page.md", "to": "notes.md"}));
    assert!(super::taint::is_tainted(
        &desk.ws(),
        &desk.ws().join("notes.md")
    ));
    // An undo puts the same text back under the old name.
    assert!(super::taint::is_tainted(
        &desk.ws(),
        &desk.ws().join("page.md")
    ));
}

#[test]
fn a_secret_never_reaches_a_memory_file() {
    let key = "sk-abcdefghijklmnopqrstuv";
    let desk = Desk::new(&[("MEMORY.md", "- one\n"), ("k.txt", &format!("{key}\n"))]);
    let out = desk.patch(&format!(
        "*** Begin Patch\n*** Update File: MEMORY.md\n - one\n+- key {key}\n*** End Patch"
    ));
    assert!(
        out.contains("updated MEMORY.md (secrets redacted)"),
        "{out}"
    );
    let memory = std::fs::read_to_string(desk.ws().join("MEMORY.md")).unwrap();
    assert!(memory.starts_with("- one\n- key "), "{memory}");
    assert!(!memory.contains(key), "{memory}");
    let out = desk.fails(
        "rename_path",
        json!({"from": "k.txt", "to": "sub/MEMORY.md"}),
    );
    assert!(out.text.contains("holds a secret"), "{}", out.text);
    assert!(!desk.ws().join("sub").exists());
}

#[test]
fn a_failure_part_way_puts_back_what_was_already_done() {
    use super::file_ops::{commit, Change};
    let desk = Desk::new(&[("a", "a\n"), ("b", "b\n"), ("c", "c\n"), ("taken", "t\n")]);
    let at = |name: &str| desk.ws().join(name);
    let err = commit(
        &desk.ws(),
        None,
        &[
            Change::Write {
                path: at("a"),
                old: Some(b"a\n".to_vec()),
                new: b"new\n".to_vec(),
            },
            Change::Write {
                path: at("n/m/new"),
                old: None,
                new: b"new\n".to_vec(),
            },
            Change::Remove {
                path: at("b"),
                old: b"b\n".to_vec(),
            },
            Change::Move {
                from: at("c"),
                to: at("d"),
                old: b"c\n".to_vec(),
                new: Some(b"C\n".to_vec()),
            },
            // Something took the name after the plan was made.
            Change::Move {
                from: at("a"),
                to: at("taken"),
                old: b"a\n".to_vec(),
                new: None,
            },
        ],
    )
    .unwrap_err();
    assert!(
        err.ends_with("already exists. Nothing was changed."),
        "{err}"
    );
    desk.holds(&[("a", "a\n"), ("b", "b\n"), ("c", "c\n"), ("taken", "t\n")]);
    assert!(!at("n").exists());
}

#[test]
fn every_gate_sees_every_path_of_a_call() {
    use super::file_ops::{changes, Leaves};
    use crate::harness::HardClass;
    let patch = |body: &str| json!({"patch": format!("*** Begin Patch\n{body}\n*** End Patch")});
    let edit =
        patch("*** Update File: a.rs\n*** Move to: b.rs\n-x\n+y\n*** Add File: AGENTS.md\n+x");
    let path = |path: &str, leaves| (path.to_string(), leaves);
    assert_eq!(
        changes("apply_patch", &edit),
        [
            path("a.rs", Leaves::Moved),
            path("b.rs", Leaves::File),
            path("AGENTS.md", Leaves::File)
        ]
    );
    let class = |tool: &str, args: &Value| crate::harness::hard_class(tool, &args.to_string());
    assert_eq!(
        class("apply_patch", &edit),
        class("write", &json!({"path": "AGENTS.md"}))
    );
    assert_eq!(
        class("apply_patch", &patch("*** Add File: a.txt\n+x")),
        None
    );
    let gone = patch("*** Add File: a.txt\n+x\n*** Delete File: b.txt");
    assert_eq!(class("apply_patch", &gone), Some(HardClass::Delete));
    assert_eq!(
        class("delete_file", &json!({"path": "b"})),
        Some(HardClass::Delete)
    );
    assert_eq!(class("rename_path", &json!({"from": "a", "to": "b"})), None);
}

#[test]
fn a_read_only_chat_runs_none_of_them() {
    use crate::gate::{decide, Decision, Gate};
    for name in ["apply_patch", "multi_edit", "delete_file", "rename_path"] {
        assert!(super::needs_workspace(name), "{name}");
        assert!(super::is_path_tool(name), "{name}");
        let refused = decide(&Gate::phase_readonly(), name, false, None);
        assert!(matches!(refused, Decision::Refuse(_)), "{name}");
    }
}

#[test]
fn a_rename_to_the_same_file_never_says_to_delete_it() {
    let desk = Desk::new(&[("a.txt", "a\n")]);
    let patch = "*** Begin Patch\n*** Update File: a.txt\n*** Move to: ./a.txt\n*** End Patch";
    for (tool, args) in [
        ("rename_path", json!({"from": "a.txt", "to": "./a.txt"})),
        ("apply_patch", json!({ "patch": patch })),
    ] {
        let out = desk.fails(tool, args);
        assert!(
            out.text
                .contains("a.txt and its new name are the same file on this disk"),
            "{tool}: {}",
            out.text
        );
        assert!(!out.text.contains("delete the file"), "{}", out.text);
        desk.holds(&[("a.txt", "a\n")]);
    }
}

#[test]
fn undo_of_a_move_out_of_a_private_folder_never_loses_the_file() {
    let desk = Desk::new(&[("a.txt", "a\n")]);
    let home = desk.dir.path().join("home");
    let private = home.join(".ssh").join("config");
    std::fs::create_dir_all(private.parent().unwrap()).unwrap();
    std::fs::write(&private, "Host x\n").unwrap();
    // Windows reads home from USERPROFILE first.
    let before = ["HOME", "USERPROFILE"].map(|name| (name, std::env::var_os(name)));
    for (name, _) in &before {
        unsafe { std::env::set_var(name, &home) };
    }
    let step = file_checkpoint::begin_step(&desk.chat);
    desk.ok(
        "rename_path",
        json!({"from": private.to_str().unwrap(), "to": "config"}),
    );
    desk.ok("delete_file", json!({"path": "a.txt"}));
    desk.undo(step);
    for (name, value) in before {
        match value {
            Some(value) => unsafe { std::env::set_var(name, value) },
            None => unsafe { std::env::remove_var(name) },
        }
    }
    // No step copies a private file, so the move stays; the rest is undone.
    desk.holds(&[("a.txt", "a\n"), ("config", "Host x\n")]);
    assert!(!private.exists());
}
