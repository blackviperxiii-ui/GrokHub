//! Backups and undo through the real loop: what they keep, where they look,
//! and what they leave alone.

use super::*;
use crate::harness::{list_backups, undo_backup, UndoAsk};
use crate::work::test_support::{git, git_repo, scratch};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

struct Fixture {
    base: PathBuf,
    cfg: PathBuf,
    ws: PathBuf,
    _guard: crate::perm::ConfigGuard,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let base = scratch(tag);
        let (cfg, ws) = (base.join("cfg"), base.join("ws"));
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let guard = crate::perm::ConfigGuard::set(&cfg);
        Self {
            base,
            cfg,
            ws,
            _guard: guard,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let dir = self.base.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn undo_newest(&self) -> Result<crate::harness::UndoBackupResult, String> {
        let newest = list_backups(&self.cfg).remove(0);
        undo_backup(&self.cfg, &newest.action_id, UndoAsk::from_click())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn conv(tag: &str) -> String {
    format!("backup-{tag}-{}", std::process::id())
}

fn shell(id: &str, command: &str) -> FunctionCall {
    call(
        id,
        "run_terminal_command",
        &json!({ "command": command }).to_string(),
    )
}

fn write(id: &str, path: &Path, content: &str) -> FunctionCall {
    call(
        id,
        "write",
        &json!({ "path": path.to_string_lossy(), "content": content }).to_string(),
    )
}

/// One turn with each call in a reply of its own. Returns the tool outputs.
fn turn_in(dir: &Path, conv: &str, calls: Vec<FunctionCall>) -> String {
    let permits = Answer {
        answer: PermAnswer::Allow,
        asks: AtomicUsize::new(0),
    };
    let script = script_calls(calls.into_iter().map(|c| vec![c]).collect());
    let (_, history, _) = drive(
        &script,
        dir,
        conv,
        "do the step",
        chat(gate::PermMode::Always, true, false),
        None,
        &permits,
        None,
    );
    tool_outputs(&history)
        .into_iter()
        .map(|(_, out)| out)
        .collect::<Vec<_>>()
        .join("\n")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| format!("<{}: {e}>", path.display()))
}

#[test]
fn a_delete_after_a_mid_turn_bind_is_undoable_and_a_later_choice_wins() {
    let fx = Fixture::new("bind");
    let (a, b) = (fx.folder("proj-a"), fx.folder("proj-b"));
    fs::write(a.join("old.txt"), "kept in a").unwrap();
    let id = conv("bind");
    let (bound, _) =
        tools::project_folder::run(&id, &json!({ "path": a.to_string_lossy() }), false);
    assert!(!bound.failed, "{}", bound.text);

    let out = turn_in(&fx.ws, &id, vec![shell("d1", "rm old.txt")]);
    assert!(!a.join("old.txt").exists(), "{out}");
    let undone = fx.undo_newest().unwrap();
    assert_eq!(undone.restored_paths, 1, "{out}");
    assert_eq!(read(&a.join("old.txt")), "kept in a");

    crate::clear_live_project_folder(&id);
    let out = turn_in(&b, &id, vec![write("w1", Path::new("new.txt"), "in b")]);
    assert_eq!(read(&b.join("new.txt")), "in b", "{out}");
    assert!(!a.join("new.txt").exists());
}

#[test]
fn a_copy_in_a_project_chat_leaves_the_index_and_stashes_alone() {
    let _scope = crate::code_panel::TestSessionScope::enter();
    let fx = Fixture::new("panel");
    git_repo(&fx.ws);
    fs::write(fx.ws.join("README"), "staged\n").unwrap();
    git(&fx.ws, &["add", "README"]);
    let head = git(&fx.ws, &["rev-parse", "HEAD"]);
    let id = conv("panel");
    crate::code_panel::bind_session(&id, &fx.cfg, Some(&fx.ws));

    let out = turn_in(&fx.ws, &id, vec![shell("c1", "cp README copy.txt")]);
    assert_eq!(read(&fx.ws.join("copy.txt")), "staged\n", "{out}");
    assert_eq!(
        git(&fx.ws, &["diff", "--cached", "--name-only"]),
        "README\n"
    );
    assert_eq!(git(&fx.ws, &["stash", "list"]), "");
    assert_eq!(git(&fx.ws, &["rev-parse", "HEAD"]), head);

    let plain = fx.folder("plain");
    fs::write(plain.join("a.txt"), "plain").unwrap();
    let id = conv("plain");
    crate::code_panel::bind_session(&id, &fx.cfg, Some(&plain));
    let out = turn_in(&plain, &id, vec![shell("c2", "cp a.txt b.txt")]);
    assert_eq!(read(&plain.join("b.txt")), "plain", "{out}");
    assert!(!plain.join(".loadout-backups").exists());
}

/// A repo on a work branch, stopped in a merge with one conflict.
fn conflicted_repo(dir: &Path) {
    git_repo(dir);
    git(dir, &["checkout", "-b", "side"]);
    fs::write(dir.join("README"), "side\n").unwrap();
    git(dir, &["commit", "-am", "side"]);
    git(dir, &["checkout", "-b", "work", "HEAD~1"]);
    fs::write(dir.join("README"), "work\n").unwrap();
    git(dir, &["commit", "-am", "work"]);
    let merged = std::process::Command::new("git")
        .args(["merge", "side"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(!merged.status.success());
}

#[test]
fn a_step_during_a_conflicted_merge_leaves_it_unresolved() {
    let _scope = crate::code_panel::TestSessionScope::enter();
    let fx = Fixture::new("conflict");
    conflicted_repo(&fx.ws);
    let head = git(&fx.ws, &["rev-parse", "HEAD"]);
    let id = conv("conflict");
    crate::code_panel::bind_session(&id, &fx.cfg, Some(&fx.ws));

    let out = turn_in(&fx.ws, &id, vec![shell("c1", "cp README copy.txt")]);
    assert!(fx.ws.join("copy.txt").exists(), "{out}");
    assert_eq!(git(&fx.ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&fx.ws, &["diff", "--name-only", "--diff-filter=U"]),
        "README\n"
    );
    assert!(fx.ws.join(".git").join("MERGE_HEAD").exists());

    // The opt-in nonstop checkpoint keeps the files and commits nothing.
    let entry = crate::code_panel::checkpoint_before_risky_step(
        &fx.cfg,
        &fx.ws,
        crate::code_panel::RiskyActionKind::Overwrite,
        "before a step",
    )
    .unwrap();
    assert_eq!(git(&fx.ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&fx.ws, &["diff", "--name-only", "--diff-filter=U"]),
        "README\n"
    );
    assert_eq!(git(&fx.ws, &["stash", "list"]), "");
    assert_eq!(
        git(&fx.ws, &["show", &format!("{}:copy.txt", entry.ref_value)]),
        read(&fx.ws.join("copy.txt"))
    );
}

#[test]
fn undo_restores_a_file_deleted_through_a_parent_folder() {
    let fx = Fixture::new("dotdot");
    let target = fx.base.join("beside.txt");
    fs::write(&target, "beside").unwrap();
    let out = turn_in(
        &fx.ws,
        &conv("dotdot"),
        vec![shell("d1", "rm ../beside.txt")],
    );
    assert!(!target.exists(), "{out}");
    assert_eq!(fx.undo_newest().unwrap().restored_paths, 1);
    assert_eq!(read(&target), "beside");
}

#[cfg(unix)]
#[test]
fn undo_restores_through_a_linked_folder_and_brings_nested_links_back() {
    use std::os::unix::fs::symlink;
    let fx = Fixture::new("links");
    let real = fx.folder("real");
    symlink(&real, fx.ws.join("linked")).unwrap();
    let proj = real.join("proj");
    fs::create_dir_all(&proj).unwrap();
    fs::write(proj.join("a.txt"), "a").unwrap();
    symlink("a.txt", proj.join("link")).unwrap();

    let out = turn_in(
        &fx.ws,
        &conv("links"),
        vec![shell("d1", "rm -rf linked/proj")],
    );
    assert!(!proj.exists(), "{out}");
    fx.undo_newest().unwrap();
    assert_eq!(read(&proj.join("a.txt")), "a");
    assert_eq!(
        fs::read_link(proj.join("link")).unwrap(),
        Path::new("a.txt")
    );
}

#[test]
fn undo_replaces_a_read_only_file_and_goes_on_past_a_failure() {
    let fx = Fixture::new("readonly");
    let dir = fx.ws.join("d");
    fs::create_dir_all(&dir).unwrap();
    for name in ["a", "b", "z"] {
        fs::write(dir.join(name), format!("old {name}")).unwrap();
    }
    let lock = |path: &Path| {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms).unwrap();
    };
    lock(&dir.join("b"));
    let backup = crate::harness::prepare_tool_backup(
        &fx.cfg,
        Some(&fx.ws),
        crate::harness::HardClass::Delete,
        "run_terminal_command",
        r#"{"command":"rm -rf d"}"#,
    )
    .unwrap();
    fs::remove_file(dir.join("z")).unwrap();
    // A folder now sits where `a` was, so `a` can't come back.
    fs::remove_file(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("a")).unwrap();

    let err = undo_backup(&fx.cfg, &backup.action_id, UndoAsk::from_click()).unwrap_err();
    assert!(err.contains(&dir.join("a").display().to_string()), "{err}");
    assert_eq!(read(&dir.join("z")), "old z");

    fs::remove_dir(dir.join("a")).unwrap();
    let undone = undo_backup(&fx.cfg, &backup.action_id, UndoAsk::from_click()).unwrap();
    assert_eq!(undone.restored_paths, 4);
    assert_eq!(read(&dir.join("a")), "old a");
    assert_eq!(read(&dir.join("b")), "old b");
    assert!(fs::metadata(dir.join("b"))
        .unwrap()
        .permissions()
        .readonly());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
}

#[test]
fn a_rewind_step_restores_a_write_outside_the_workspace_beside_a_command() {
    let fx = Fixture::new("mixed");
    let inside = fx.ws.join("in.txt");
    let outside = fx.folder("elsewhere").join("out.txt");
    fs::write(&inside, "in before").unwrap();
    fs::write(&outside, "out before").unwrap();
    let id = conv("mixed");
    let step = crate::file_checkpoint::begin_step(&id).unwrap();
    assert_eq!(
        crate::file_checkpoint::before_shell(&fx.ws, "rm -f in.txt"),
        1
    );
    crate::file_checkpoint::before_write(&outside).unwrap();
    fs::remove_file(&inside).unwrap();
    fs::write(&outside, "out after").unwrap();

    crate::file_checkpoint::restore_step(&id, step).unwrap();
    assert_eq!(read(&inside), "in before");
    assert_eq!(read(&outside), "out before");
}

fn type_text(fx: &Fixture, tag: &str, text: &str) -> (usize, String) {
    let desk = Spy {
        calls: AtomicUsize::new(0),
        halted: false,
        locked: false,
    };
    let permits = Answer {
        answer: PermAnswer::Allow,
        asks: AtomicUsize::new(0),
    };
    let typed = call("t1", "type", &json!({ "text": text }).to_string());
    let (_, history, _) = drive(
        &script_calls(vec![vec![typed]]),
        &fx.ws,
        &conv(tag),
        "type this",
        chat(gate::PermMode::Always, true, true),
        Some(&desk),
        &permits,
        None,
    );
    let out = tool_outputs(&history)
        .into_iter()
        .map(|(_, out)| out)
        .collect::<Vec<_>>()
        .join("\n");
    (desk.calls.load(Ordering::SeqCst), out)
}

#[test]
fn typed_prose_and_chained_commands_delete_nothing() {
    let fx = Fixture::new("typed");
    for dir in ["docs", "proj", "pickup"] {
        fs::create_dir_all(fx.ws.join(dir)).unwrap();
        fs::write(fx.ws.join(dir).join("old.txt"), "old").unwrap();
    }
    fs::write(fx.ws.join("AGENTS.md"), "rules").unwrap();
    for (n, text) in [
        "Erase docs",
        "Trash pickup is Tuesday",
        "cd proj && rm old.txt",
        "please read AGENTS.md first",
    ]
    .iter()
    .enumerate()
    {
        let (typed, out) = type_text(&fx, &format!("typed{n}"), text);
        assert_eq!(typed, 1, "{text}: {out}");
    }
    for dir in ["docs", "proj", "pickup"] {
        assert_eq!(read(&fx.ws.join(dir).join("old.txt")), "old");
    }
    assert_eq!(read(&fx.ws.join("AGENTS.md")), "rules");

    let (typed, out) = type_text(&fx, "typed-rm", "rm -rf proj");
    assert_eq!(typed, 0, "{out}");
    assert!(!fx.ws.join("proj").exists());
    assert!(fx.ws.join("docs").exists());
}
