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

fn prepare(fx: &Fixture, command: &str) -> crate::harness::BackupManifest {
    crate::harness::prepare_tool_backup(
        &fx.cfg,
        Some(&fx.ws),
        crate::harness::HardClass::Delete,
        "run_terminal_command",
        &json!({ "command": command }).to_string(),
    )
    .unwrap_or_else(|e| panic!("{command}: {e}"))
}

fn seed(root: &Path, rel: &str) -> PathBuf {
    let path = rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, format!("bytes of {rel}")).unwrap();
    path
}

/// `path` as seen from the home folder, so a test reads `$HOME` without
/// writing into it.
fn from_home(path: &Path) -> String {
    let home = PathBuf::from(
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap(),
    );
    let mut out = "../".repeat(home.components().count());
    let rest: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    out.push_str(&rest.join("/"));
    out
}

#[test]
fn undo_restores_deletes_named_by_globs_variables_cd_and_lists() {
    let fx = Fixture::new("expand");
    let far = fx.folder("far");
    // SAFETY: a variable only this test reads.
    unsafe { std::env::set_var("NYX_BACKUP_TEST_DIR", &far) };
    let home_rel = from_home(&far);
    let cases: Vec<(String, &Path, Vec<&str>)> = vec![
        ("rm *.log".into(), &fx.ws, vec!["a.log", "b.log"]),
        (
            "rm -f cache/*".into(),
            &fx.ws,
            vec!["cache/one", "cache/two/x"],
        ),
        ("rm logs/run-?.txt".into(), &fx.ws, vec!["logs/run-1.txt"]),
        ("rm x{1,2}.txt".into(), &fx.ws, vec!["x1.txt", "x2.txt"]),
        (
            format!("rm -rf $HOME/{home_rel}/stuff"),
            &far,
            vec!["stuff/a"],
        ),
        (format!("cd $HOME/{home_rel} && rm x"), &far, vec!["x"]),
        (
            "rm ${NYX_BACKUP_TEST_DIR}/braced.txt".into(),
            &far,
            vec!["braced.txt"],
        ),
        (
            r#"Remove-Item "$env:NYX_BACKUP_TEST_DIR\App\cache" -Recurse"#.into(),
            &far,
            vec!["App/cache/c"],
        ),
        ("cd sub && rm data.txt".into(), &fx.ws, vec!["sub/data.txt"]),
        ("cd sub\nrm next.txt".into(), &fx.ws, vec!["sub/next.txt"]),
        (
            "pushd sub; rm pushed.txt; popd".into(),
            &fx.ws,
            vec!["sub/pushed.txt"],
        ),
        (
            "Set-Location sub; Remove-Item ps.txt".into(),
            &fx.ws,
            vec!["sub/ps.txt"],
        ),
        (
            "Remove-Item p.one,q.two".into(),
            &fx.ws,
            vec!["p.one", "q.two"],
        ),
        (
            "Remove-Item -ErrorAction SilentlyContinue -Path r.one, s.two".into(),
            &fx.ws,
            vec!["r.one", "s.two"],
        ),
        (
            "rm -f quiet.txt 2> /dev/null".into(),
            &fx.ws,
            vec!["quiet.txt"],
        ),
        (
            "Get-ChildItem *.tmp | Remove-Item".into(),
            &fx.ws,
            vec!["g1.tmp", "g2.tmp"],
        ),
        (
            "Get-ChildItem deep -Recurse -Filter *.bak | Remove-Item -Force".into(),
            &fx.ws,
            vec!["deep/er/g.bak"],
        ),
    ];
    for (command, root, files) in cases {
        let paths: Vec<PathBuf> = files.iter().map(|f| seed(root, f)).collect();
        let backup = prepare(&fx, &command);
        assert!(
            backup.entries.iter().all(|e| e.existed),
            "{command}: {:?}",
            backup.entries
        );
        for path in &paths {
            fs::remove_file(path).unwrap();
        }
        undo_backup(&fx.cfg, &backup.action_id, UndoAsk::from_click()).unwrap();
        for (path, rel) in paths.iter().zip(&files) {
            assert_eq!(read(path), format!("bytes of {rel}"), "{command}");
        }
    }

    // Undo of a delete never removes a file made later.
    let backup = prepare(&fx, "cd sub && rm later.txt");
    fs::write(fx.ws.join("later.txt"), "mine").unwrap();
    fs::write(fx.ws.join("sub").join("later.txt"), "mine too").unwrap();
    let _ = undo_backup(&fx.cfg, &backup.action_id, UndoAsk::from_click());
    assert_eq!(read(&fx.ws.join("later.txt")), "mine");
    assert_eq!(read(&fx.ws.join("sub").join("later.txt")), "mine too");
}

#[test]
fn a_chained_delete_backs_up_only_what_it_deletes() {
    let fx = Fixture::new("chain");
    let old = seed(&fx.ws, "proj/old.txt");
    let main = seed(&fx.ws, "proj/main.rs");
    let out = turn_in(
        &fx.ws,
        &conv("chain"),
        vec![shell("d1", "cd proj && rm old.txt")],
    );
    assert!(!old.exists(), "{out}");
    let saved: Vec<PathBuf> = list_backups(&fx.cfg)[0]
        .entries
        .iter()
        .map(|e| PathBuf::from(&e.original_path))
        .collect();
    assert_eq!(saved, vec![old.clone()]);
    fs::write(&main, "edited later").unwrap();
    fx.undo_newest().unwrap();
    assert_eq!(read(&old), "bytes of proj/old.txt");
    assert_eq!(read(&main), "edited later");

    let gone = seed(&fx.ws, "proj/deep/x.tmp");
    let backup = prepare(&fx, "find . -name '*.tmp' -delete");
    let saved: Vec<PathBuf> = backup
        .entries
        .iter()
        .map(|e| PathBuf::from(&e.original_path))
        .collect();
    assert_eq!(saved, vec![gone]);
}

#[test]
fn a_failure_later_in_a_chain_keeps_the_delete_and_its_backup() {
    let fx = Fixture::new("chainfail");
    let a = seed(&fx.ws, "a");
    let out = turn_in(
        &fx.ws,
        &conv("chainfail"),
        vec![shell("d1", "rm a && exit 3")],
    );
    assert!(!a.exists(), "{out}");
    assert!(!out.contains("Auto-restored"), "{out}");
    assert_eq!(fx.undo_newest().unwrap().restored_paths, 1);
    assert_eq!(read(&a), "bytes of a");
}

#[test]
fn the_agents_own_delete_tools_run_and_land_in_the_change_ledger() {
    use crate::harness::{ChangeKind, ChangeLedger};
    use crate::self_manage::{run, SelfCtx};
    let fx = Fixture::new("selfdel");
    let ctx = SelfCtx::new(&fx.cfg);
    let made = run(
        &ctx,
        "skill_create",
        &json!({ "name": "weekly-report", "instructions": "open report.md", "reason": "asked" }),
        &mut |_| None,
    );
    assert!(!made.failed, "{}", made.text);
    let made = run(
        &ctx,
        "automation_create",
        &json!({ "instructions": "sweep the inbox", "every": "1h", "reason": "asked" }),
        &mut |_| None,
    );
    assert!(!made.failed, "{}", made.text);
    let id = made
        .text
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("created ")
        .to_string();
    let skill = fx.cfg.join("skills").join("weekly-report").join("SKILL.md");
    assert!(skill.exists());

    let out = turn_in(
        &fx.ws,
        &conv("selfdel"),
        vec![
            call(
                "s1",
                "skill_delete",
                &json!({ "name": "weekly-report", "reason": "stale" }).to_string(),
            ),
            call(
                "a1",
                "automation_delete",
                &json!({ "id": id, "reason": "stale" }).to_string(),
            ),
        ],
    );
    assert!(!skill.exists(), "{out}");
    assert!(out.contains(&format!("deleted {id}")), "{out}");
    let ops = |ledger: ChangeLedger| -> Vec<String> {
        ledger
            .all()
            .iter()
            .map(|c| c.op.as_str().to_string())
            .collect()
    };
    assert_eq!(ops(ChangeLedger::load(&fx.cfg)), ["create", "delete"]);
    assert_eq!(
        ops(ChangeLedger::load_kind(&fx.cfg, ChangeKind::Automation)),
        ["create", "delete"]
    );
    for tool in ["connection_remove", "scheduler_delete", "connection_delete"] {
        let backup = crate::harness::prepare_tool_backup(
            &fx.cfg,
            Some(&fx.ws),
            crate::harness::HardClass::Delete,
            tool,
            r#"{"name":"x","task_id":"y"}"#,
        )
        .unwrap();
        assert_eq!(
            backup.strategy,
            crate::harness::BackupStrategy::ChangeLedgerRecord,
            "{tool}"
        );
    }
}

#[test]
fn a_deleted_branch_goes_and_undo_brings_it_back() {
    let fx = Fixture::new("branch");
    git_repo(&fx.ws);
    git(&fx.ws, &["branch", "old"]);
    let tip = git(&fx.ws, &["rev-parse", "old"]);
    git(&fx.ws, &["commit", "--allow-empty", "-m", "newer"]);
    let head = git(&fx.ws, &["rev-parse", "HEAD"]);
    let on = git(&fx.ws, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let out = turn_in(
        &fx.ws,
        &conv("branch"),
        vec![shell("d1", "git branch -d old")],
    );
    assert_eq!(
        git(&fx.ws, &["branch", "--list", "old"]).trim(),
        "",
        "{out}"
    );
    fx.undo_newest().unwrap();
    assert_eq!(git(&fx.ws, &["rev-parse", "old"]), tip);
    assert_eq!(git(&fx.ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&fx.ws, &["rev-parse", "--abbrev-ref", "HEAD"]), on);
}

#[cfg(unix)]
#[test]
fn a_delete_with_an_unknown_target_runs_behind_the_workspace_checkpoint() {
    let fx = Fixture::new("unknown");
    let gone = seed(&fx.ws, "gone.txt");
    let id = conv("unknown");
    let out = turn_in(
        &fx.ws,
        &id,
        vec![shell("d1", r#"rm -f "$(printf gone.txt)""#)],
    );
    assert!(!gone.exists(), "{out}");
    let backup = list_backups(&fx.cfg).remove(0);
    assert_eq!(serde_json::to_value(&backup).unwrap()["partial"], true);
    let step = crate::file_checkpoint::list_steps(&id)[0].step;
    crate::file_checkpoint::restore_step(&id, step).unwrap();
    assert_eq!(read(&gone), "bytes of gone.txt");
    prepare(&fx, "Clear-RecycleBin -Force");
}

#[test]
fn powershell_registry_forms_take_a_registry_backup() {
    use crate::harness::{backup_strategy_for, extract_registry_key, BackupStrategy, HardClass};
    for (class, command) in [
        (
            HardClass::SystemAdmin,
            r"Set-ItemProperty -Path 'HKCU:\Software\Demo' -Name A -Value 1",
        ),
        (
            HardClass::SystemAdmin,
            r"New-ItemProperty 'HKCU:\Software\Demo' -Name A -Value 1",
        ),
        (
            HardClass::SystemAdmin,
            r"Set-ItemProperty -Path:HKCU:\Software\Demo -Name A -Value 1",
        ),
        (
            HardClass::Delete,
            r"Remove-Item HKCU:\Software\Demo -Recurse",
        ),
        (
            HardClass::Delete,
            r"Remove-Item -Path 'HKCU:\Software\Demo'",
        ),
    ] {
        let args = json!({ "command": command }).to_string();
        assert_eq!(
            extract_registry_key(&args).as_deref(),
            Some(r"HKCU\Software\Demo"),
            "{command}"
        );
        assert_eq!(
            backup_strategy_for(class, &args),
            BackupStrategy::RegistryExport,
            "{command}"
        );
    }
}

#[test]
fn undo_of_a_placeholder_backup_says_there_is_nothing_to_restore() {
    let fx = Fixture::new("placeholder");
    let backup = crate::harness::snapshot_restore_point(
        &fx.cfg,
        "before reboot",
        crate::harness::HardClass::IrreversibleOs,
        "run_terminal_command",
        "reboot",
    )
    .unwrap();
    let err = undo_backup(&fx.cfg, &backup.action_id, UndoAsk::from_click()).unwrap_err();
    assert!(err.contains("nothing to restore"), "{err}");
    assert_eq!(list_backups(&fx.cfg)[0].restored_ms, None);
}

#[test]
fn power_and_disk_commands_follow_one_policy_on_every_platform() {
    let fx = Fixture::new("policy");
    let verdict = |attended: bool, command: &str| {
        gate::decide_with(
            &chat(gate::PermMode::Always, attended, false),
            "run_terminal_command",
            &json!({ "command": command }).to_string(),
            true,
            None,
            &fx.ws,
            None,
        )
    };
    for (command, ask) in [
        ("sudo reboot", "Reboot the machine at 3am"),
        ("shutdown /r /t 0", "Restart the computer after updates"),
        ("Restart-Computer -Force", "Please restart the PC"),
        ("sudo shutdown -h now", "Shut down the server tonight"),
        ("Format-Volume -DriveLetter E", "Format the E drive"),
        ("diskpart /s wipe.txt", "Run diskpart on the spare disk"),
        ("sudo fdisk /dev/sdb", "Repartition /dev/sdb"),
        ("sudo parted /dev/sdb mklabel gpt", "Partition /dev/sdb"),
    ] {
        assert_eq!(
            verdict(true, command),
            gate::Decision::Run,
            "attended {command}"
        );
        for other in [
            "Check the build logs",
            "Install the updates",
            "Don't reboot tonight",
        ] {
            let _ask = crate::harness::provenance::ask_for_test(other);
            assert!(
                matches!(verdict(false, command), gate::Decision::Refuse(_)),
                "unattended {command} after {other}"
            );
        }
        let _ask = crate::harness::provenance::ask_for_test(ask);
        assert_eq!(
            verdict(false, command),
            gate::Decision::Run,
            "{command} after {ask}"
        );
    }
    // A harmless first part hides nothing.
    let _ask = crate::harness::provenance::ask_for_test("Tidy the folder");
    assert!(matches!(
        verdict(false, "rm a.txt; sudo reboot"),
        gate::Decision::Refuse(_)
    ));
    assert_eq!(verdict(false, "sudo fdisk -l"), gate::Decision::Run);
}

#[test]
fn an_unattended_turn_types_a_reboot_only_when_its_job_asks() {
    let fx = Fixture::new("typedreboot");
    let typed = |tag: &str, ask: &str, attended: bool| {
        let desk = Spy {
            calls: AtomicUsize::new(0),
            halted: false,
            locked: false,
        };
        let permits = Answer {
            answer: PermAnswer::Allow,
            asks: AtomicUsize::new(0),
        };
        let step = call(
            "t1",
            "type",
            &json!({ "text": "sudo fdisk /dev/sdb" }).to_string(),
        );
        let (_, history, _) = drive(
            &script_calls(vec![vec![step]]),
            &fx.ws,
            &conv(tag),
            ask,
            chat(gate::PermMode::Always, attended, true),
            Some(&desk),
            &permits,
            None,
        );
        (desk.calls.load(Ordering::SeqCst), tool_outputs(&history))
    };
    let (n, out) = typed("os-here", "set up the spare disk", true);
    assert_eq!(n, 1, "{out:?}");
    let (n, out) = typed("os-away", "check the logs", false);
    assert_eq!(n, 0, "{out:?}");
    let (n, out) = typed("os-asked", "partition the spare disk", false);
    assert_eq!(n, 1, "{out:?}");
}

#[test]
fn empty_runs_evict_no_rewind_history() {
    use crate::file_checkpoint as fcp;
    let fx = Fixture::new("emptyruns");
    let file = seed(&fx.ws, "a.txt");
    fcp::begin_step("real").unwrap();
    fcp::before_write(&file).unwrap();
    for n in 0..25 {
        let id = format!("empty-{n}");
        fcp::checkpoint_mark_turn(&id).unwrap();
        fcp::begin_step(&id).unwrap();
    }
    fcp::begin_step("next").unwrap();
    fcp::before_write(&file).unwrap();
    assert_eq!(fcp::list_steps("real").len(), 1);
    fcp::clear_active_for_tests();
}

#[test]
fn files_an_edited_gitignore_reveals_are_not_counted_as_created() {
    use crate::file_checkpoint as fcp;
    let fx = Fixture::new("ignore");
    let ignore = fx.ws.join(".gitignore");
    fs::write(&ignore, "*.secret\nout/\n").unwrap();
    let kept = seed(&fx.ws, "a.secret");
    let nested = seed(&fx.ws, "out/b.txt");
    fcp::begin_step("ign").unwrap();
    assert_eq!(fcp::before_shell(&fx.ws, "make"), 1);
    fs::write(&ignore, "").unwrap();
    seed(&fx.ws, "made.txt");
    let changed: Vec<(String, String)> = fcp::checkpoint_changes("ign", &fx.ws)
        .into_iter()
        .map(|c| (c.path, c.status))
        .collect();
    assert_eq!(
        changed,
        [
            (".gitignore".to_string(), "modified".to_string()),
            ("made.txt".to_string(), "added".to_string())
        ]
    );
    fcp::checkpoint_undo_all("ign", &fx.ws).unwrap();
    assert_eq!(read(&kept), "bytes of a.secret");
    assert_eq!(read(&nested), "bytes of out/b.txt");
    fcp::clear_active_for_tests();
}
