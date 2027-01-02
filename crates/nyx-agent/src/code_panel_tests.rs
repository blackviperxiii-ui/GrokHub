use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nyx_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};

use super::*;
use crate::gate::Decision;
use crate::route::local::{LocalCapacity, LocalGate};
use crate::route::local_repeat::REPEAT_NOTE;
use crate::route::table::RoutingTable;
use crate::route::{RouteInput, Router};

fn scratch_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("nyx-code-panel-tests")
        .join(format!(
            "{label}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_git_repo(dir: &Path, branch: &str) {
    git_in(dir, &["init", "-b", branch]);
    git_in(dir, &["config", "user.name", "Test User"]);
    git_in(dir, &["config", "user.email", "test@example.com"]);
    // The runner's own line-ending setting must not reach the test's reset.
    git_in(dir, &["config", "core.autocrlf", "false"]);
    fs::write(dir.join("app.txt"), "initial content\n").expect("write app.txt");
    git_in(dir, &["add", "."]);
    git_in(dir, &["commit", "-m", "initial"]);
}

fn test_registry() -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::ApiKey;
    let grok = ModelMeta {
        id: "grok-4.7".into(),
        context_length: Some(500_000),
        prices: Prices {
            prompt: Some(20_000),
            completion: Some(100_000),
            ..Prices::default()
        },
        efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![grok]),
            Listing::new(
                SourceKind::Local,
                vec![crate::route::local::tier_meta("local:small")],
            ),
        ],
        &[],
        1_000,
    );
    reg
}

#[test]
fn defaults_are_off_and_saved_independently_per_project() {
    let root = scratch_dir("per-project");
    let cfg = root.join("config");
    let proj_a = root.join("proj-a");
    let proj_b = root.join("proj-b");
    fs::create_dir_all(&proj_a).unwrap();
    fs::create_dir_all(&proj_b).unwrap();

    // The nonstop toggle is off by default for every project.
    let def_a = load_settings(&cfg, &proj_a);
    assert!(!def_a.local_only_nonstop);
    assert_eq!(def_a.backup_retention_warn, 20);

    // Turning nonstop on for project A leaves project B untouched.
    let saved = save_settings(
        &cfg,
        &proj_a,
        PanelSettings {
            local_only_nonstop: true,
            code_local_only: true,
            backup_retention_warn: 5,
        },
    )
    .unwrap();
    assert!(saved.local_only_nonstop);
    assert_eq!(load_settings(&cfg, &proj_a), saved);
    assert_eq!(load_settings(&cfg, &proj_b), PanelSettings::default());
}

fn surface_route(code_local_only: bool, app_local_only: bool) -> crate::route::Route {
    let reg = test_registry();
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();
    let input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.2,
        ctx_tokens: 2_000,
        needs_tools: true,
        local: LocalGate {
            enabled: true,
            tier: "local:small".into(),
            offline_switch: app_local_only,
            capacity: LocalCapacity {
                ready: true,
                level: nyx_core::local_governor::Level::Normal,
            },
            ..LocalGate::default()
        },
        code_local_only,
        text: "hello",
        ..RouteInput::default()
    };
    Router::choose(&input, &reg, &profiles, &table, 1_000)
}

fn write_scope_files(cfg: &Path, proj: &Path, origin: &str, app_on: bool, previous: bool) {
    fs::create_dir_all(cfg).unwrap();
    fs::create_dir_all(proj).unwrap();
    let key = project_key(proj);
    let settings = serde_json::json!({
        "entries": [{
            "projectKey": key,
            "localOnlyNonstop": false,
            "codeLocalOnly": false,
            "backupBeforeRisky": false,
            "backupRetentionWarn": 20
        }]
    });
    fs::write(
        cfg.join(SETTINGS_FILE),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
    let app = serde_json::json!({
        "localOnly": app_on,
        "origin": origin,
        "previous": previous,
        "migrated": false,
        "log": ""
    });
    fs::write(
        cfg.join(APP_LOCAL_ONLY_FILE),
        serde_json::to_string_pretty(&app).unwrap(),
    )
    .unwrap();
}

/// Code local-only on, app-wide off: Chat and Pulse stay on grok-4.7.
/// The Code session is local:small with rule code:local_only.
#[test]
fn code_local_only_does_not_force_chat_or_pulse() {
    let _scope = TestSessionScope::enter();
    let root = scratch_dir("scope-code-on");
    let cfg = root.join("config");
    let proj = root.join("proj");
    fs::create_dir_all(&proj).unwrap();
    save_settings(
        &cfg,
        &proj,
        PanelSettings {
            local_only_nonstop: true,
            code_local_only: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    bind_session("code-chat", &cfg, Some(&proj));

    assert!(session_local_only("code-chat"));
    assert!(!session_local_only("hangout-chat"));
    assert!(!session_local_only("pulse-writer"));
    assert!(!call_code_local_only("code-chat", "pulse-writer"));
    assert!(!call_code_local_only("code-chat", "hangout-chat"));
    assert!(call_code_local_only("code-chat", ""));
    assert!(call_code_local_only("code-chat", "ep-1a-1"));
    assert!(call_code_local_only("code-chat", "code-chat/agent-1"));
    assert!(!app_wide_local_only(&cfg));

    let code = surface_route(true, false);
    assert_eq!(code.model, "local:small");
    assert!(code.rule_ids.iter().any(|rule| rule == "code:local_only"));

    let chat = surface_route(
        session_local_only("hangout-chat"),
        app_wide_local_only(&cfg),
    );
    assert_eq!(chat.model, "grok-4.7");
    assert!(!chat.rule_ids.iter().any(|rule| rule == "code:local_only"));

    let pulse = surface_route(
        session_local_only("pulse-writer"),
        app_wide_local_only(&cfg),
    );
    assert_eq!(pulse.model, "grok-4.7");
    assert!(!pulse.rule_ids.iter().any(|rule| rule == "code:local_only"));
}

/// App-wide local-only on, Code setting off: the Code session follows the
/// app-wide rule and the Code setting stays false.
#[test]
fn app_wide_local_only_applies_when_code_setting_is_off() {
    let _scope = TestSessionScope::enter();
    let root = scratch_dir("scope-app-on");
    let cfg = root.join("config");
    let proj = root.join("proj");
    write_scope_files(&cfg, &proj, "settings", true, false);
    let first = migrate_local_only_scope(&cfg);
    assert_eq!(
        first.log,
        "kept settings app-wide local_only true; code setting left false"
    );
    let saved = load_settings(&cfg, &proj);
    assert!(!saved.code_local_only);
    assert!(!saved.local_only_nonstop);
    assert!(app_wide_local_only(&cfg));

    bind_session("code-chat", &cfg, Some(&proj));
    assert!(!session_local_only("code-chat"));
    let route = surface_route(false, true);
    assert_eq!(route.model, "grok-4.7");
    assert!(route.no_route);
    assert!(route.rule_ids.iter().any(|rule| rule == "offline:switch"));
    assert!(!route.rule_ids.iter().any(|rule| rule == "code:local_only"));

    let app_before = fs::read(cfg.join(APP_LOCAL_ONLY_FILE)).unwrap();
    let settings_before = fs::read(cfg.join(SETTINGS_FILE)).unwrap();
    let second = migrate_local_only_scope(&cfg);
    assert_eq!(second.log, "already migrated, no-op");
    assert!(!second.moved);
    assert_eq!(fs::read(cfg.join(APP_LOCAL_ONLY_FILE)).unwrap(), app_before);
    assert_eq!(fs::read(cfg.join(SETTINGS_FILE)).unwrap(), settings_before);
}

/// A Code-toggle app-wide value moves onto the Code setting and the app-wide
/// flag returns to the previous value. A user-set value stays. Second run is a no-op.
#[test]
fn migration_moves_code_toggle_origin_and_keeps_settings_origin() {
    let root = scratch_dir("scope-migrate");
    let cfg = root.join("config");
    let proj = root.join("proj");
    write_scope_files(&cfg, &proj, "code_toggle", true, false);
    let key = project_key(&proj);
    let moved = migrate_local_only_scope(&cfg);
    assert!(moved.moved);
    assert!(moved.log.contains("moved code_toggle"));
    assert!(moved.log.contains(&key));
    assert!(moved.log.contains("reset app-wide local_only to false"));
    let saved = load_settings(&cfg, &proj);
    assert!(saved.code_local_only);
    assert!(saved.local_only_nonstop);
    assert!(!app_wide_local_only(&cfg));

    let app_before = fs::read(cfg.join(APP_LOCAL_ONLY_FILE)).unwrap();
    let settings_before = fs::read(cfg.join(SETTINGS_FILE)).unwrap();
    let again = migrate_local_only_scope(&cfg);
    assert_eq!(again.log, "already migrated, no-op");
    assert!(!again.moved);
    assert_eq!(fs::read(cfg.join(APP_LOCAL_ONLY_FILE)).unwrap(), app_before);
    assert_eq!(fs::read(cfg.join(SETTINGS_FILE)).unwrap(), settings_before);
}

#[test]
fn ac1_local_only_routes_strictly_local_and_never_escalates_to_frontier() {
    let reg = test_registry();
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();
    let mut input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.95,
        ctx_tokens: 8_000,
        needs_tools: true,
        needs_image: true,
        local: LocalGate {
            enabled: true,
            tier: "local:small".into(),
            local_verify_failed: true,
            capacity: LocalCapacity {
                ready: true,
                level: nyx_core::local_governor::Level::Normal,
            },
            ..LocalGate::default()
        },
        code_local_only: true,
        text: "refactor the entire compiler and think very hard",
        ..RouteInput::default()
    };

    // Even with high difficulty, verify failure, tools, and image, router picks local:small.
    let route = Router::choose(&input, &reg, &profiles, &table, 1_000);
    assert!(!route.no_route);
    assert_eq!(route.model, "local:small");
    assert!(route.rule_ids.iter().any(|r| r == "code:local_only"));

    // If no local model is ready, it pauses instead of escalating to grok-4.7.
    input.local.enabled = false;
    input.local.capacity.ready = false;
    let paused = Router::choose(&input, &reg, &profiles, &table, 1_000);
    assert!(paused.no_route);
    assert!(paused.rule_ids.iter().any(|r| r == "code:no_local"));
}

#[test]
fn ac3_checkpoint_never_commits_on_main_or_a_work_branch() {
    let root = scratch_dir("ac3-checkpoint");
    let cfg = root.join("config");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo, "main");

    // On `main`, a checkpoint MUST NOT create a commit on `main`.
    let head_on_main = git_in(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("app.txt"), "dirty on main\n").unwrap();
    let main_entry = checkpoint_before_risky_step(
        &cfg,
        &repo,
        RiskyActionKind::Overwrite,
        "Before overwrite: write app.txt",
    )
    .unwrap();
    assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]), head_on_main);
    assert_eq!(main_entry.strategy, BackupStrategy::GitSnapshot);
    // Working tree stayed intact for the upcoming action.
    assert_eq!(
        fs::read_to_string(repo.join("app.txt")).unwrap(),
        "dirty on main\n"
    );

    // A work branch is left alone too: the snapshot sits beside it.
    git_in(&repo, &["checkout", "-b", "work/feature-1"]);
    let head_before = git_in(&repo, &["rev-parse", "HEAD"]);
    let work_entry = checkpoint_before_risky_step(
        &cfg,
        &repo,
        RiskyActionKind::Overwrite,
        "Before overwrite: write app.txt",
    )
    .unwrap();
    assert_eq!(work_entry.strategy, BackupStrategy::GitSnapshot);
    assert_eq!(work_entry.branch.as_deref(), Some("work/feature-1"));
    assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]), head_before);
    let saved = &work_entry.ref_value;
    assert_eq!(
        git_in(&repo, &["rev-parse", &format!("{saved}^")]),
        head_before
    );
    assert_eq!(
        git_in(&repo, &["show", &format!("{saved}:app.txt")]),
        "dirty on main"
    );
    assert_eq!(git_in(&repo, &["stash", "list"]), "");
}

#[test]
fn ac4_nonstop_guard_trips_the_ladder_and_only_a_repetition_cut_stops() {
    let step = "run_terminal_command\ncargo test";
    let label = "run_terminal_command cargo test";
    let err = "error[E0308]: mismatched types";

    // 1. The 3rd failure of the same step trips; the first two do not.
    let mut guard = NonstopGuard::new(10_000);
    assert_eq!(
        guard.note_call(step, label, Did::Nothing, true, err, 11_000),
        None
    );
    assert_eq!(
        guard.note_call(step, label, Did::Nothing, true, err, 12_000),
        None
    );
    let trip = guard
        .note_call(step, label, Did::Nothing, true, err, 13_000)
        .expect("3rd failure must trip");
    assert_eq!(
        trip,
        NonstopTrip::RepeatedFailure {
            step: label.into(),
            count: 3,
            last_error: err.into(),
        }
    );
    assert_eq!(
        trip.cause(),
        "`run_terminal_command cargo test` failed 3 times in a row (last error: error[E0308]: mismatched types)"
    );
    // The trip resets its streak: the next one needs three more failures.
    assert_eq!(
        guard.note_call(step, label, Did::Nothing, true, err, 14_000),
        None
    );

    // 2. 15 minutes without progress trips once, then the window restarts.
    let mut timer_guard = NonstopGuard::new(1_000_000);
    assert_eq!(timer_guard.check_clock(1_000_000 + 14 * 60_000), None);
    assert_eq!(
        timer_guard.check_clock(1_000_000 + 15 * 60_000),
        Some(NonstopTrip::NoProgress {
            elapsed_mins: 15,
            where_at: "initial step".into(),
        })
    );
    assert_eq!(timer_guard.check_clock(1_000_000 + 16 * 60_000), None);
    let idle = NonstopTrip::NoProgress {
        elapsed_mins: 15,
        where_at: "task-2: fix parser".into(),
    };
    assert_eq!(idle.cause(), "no progress for 15 min at task-2: fix parser");

    // 3. A real change resets the idle clock.
    let mut working = NonstopGuard::new(0);
    assert_eq!(
        working.note_call("edit", "edit a.rs", Did::Changed, false, "", 14 * 60_000),
        None
    );
    assert_eq!(working.check_clock(28 * 60_000), None);

    // 4. A repetition-guard cut still stops the run.
    let cut_reply = format!("done done done{REPEAT_NOTE}");
    let rep_stop = timer_guard
        .check_repetition_cut(&cut_reply, "task-3: write tests")
        .expect("repetition note must stop");
    assert_eq!(
        rep_stop,
        NonstopStopReason::RepetitionCut {
            where_at: "task-3: write tests".into(),
        }
    );
    assert!(rep_stop.status_card_body().contains("repetition guard"));
    assert!(rep_stop
        .status_card_body()
        .contains("Where: task-3: write tests"));
}

#[test]
fn a_settings_file_with_the_removed_limits_loads_and_drops_them() {
    let root = scratch_dir("removed-limits");
    let cfg = root.join("config");
    let proj = root.join("proj");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&proj).unwrap();
    let store = serde_json::json!({
        "entries": [{
            "projectKey": project_key(&proj),
            "localOnlyNonstop": true,
            "codeLocalOnly": false,
            "backupBeforeRisky": false,
            "maxRepeatedFailures": 1,
            "stallTimeoutMins": 1,
            "backupRetentionWarn": 7
        }]
    });
    fs::write(cfg.join(SETTINGS_FILE), store.to_string()).unwrap();
    let loaded = load_settings(&cfg, &proj);
    assert!(loaded.local_only_nonstop);
    assert_eq!(loaded.backup_retention_warn, 7);
    let saved = save_settings(&cfg, &proj, loaded).unwrap();
    let text = fs::read_to_string(cfg.join(SETTINGS_FILE)).unwrap();
    assert!(!text.contains("maxRepeatedFailures"), "{text}");
    assert!(!text.contains("stallTimeoutMins"), "{text}");
    assert_eq!(saved.backup_retention_warn, 7);
}

#[test]
fn ac5_dry_run_delete_creates_backup_before_tool_runs_and_classifies_all_risky_kinds() {
    let root = scratch_dir("ac5-dry-run-delete");
    let cfg = root.join("config");
    let folder = root.join("plain-project");
    fs::create_dir_all(&folder).unwrap();
    let victim = folder.join("important.txt");
    fs::write(&victim, "precious data v1\n").unwrap();

    // Classify every AC-5 risky category with literal inputs.
    let empty_edits = HashSet::new();
    assert_eq!(
        classify_risky_action(
            "run_terminal_command",
            r#"{"command":"rm important.txt"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::Delete)
    );
    assert_eq!(
        classify_risky_action(
            "write",
            r#"{"path":"important.txt","content":"new"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::Overwrite)
    );
    let mut two_edits = HashSet::new();
    two_edits.insert(folder.join("a.rs").to_string_lossy().replace('\\', "/"));
    two_edits.insert(folder.join("b.rs").to_string_lossy().replace('\\', "/"));
    assert_eq!(
        classify_risky_action(
            "search_replace",
            r#"{"file_path":"c.rs","old_string":"x","new_string":"y"}"#,
            &folder,
            &two_edits
        ),
        Some(RiskyActionKind::MassEdit)
    );
    assert_eq!(
        classify_risky_action(
            "run_terminal_command",
            r#"{"command":"git reset --hard HEAD"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::GitDiscard)
    );
    assert_eq!(
        classify_risky_action(
            "run_terminal_command",
            r#"{"command":"git clean -fd"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::GitDiscard)
    );
    assert_eq!(
        classify_risky_action(
            "run_terminal_command",
            r#"{"command":"git checkout -- important.txt"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::GitDiscard)
    );
    assert_eq!(
        classify_risky_action(
            "run_terminal_command",
            r#"{"command":"npm install lodash"}"#,
            &folder,
            &empty_edits
        ),
        Some(RiskyActionKind::PackageInstall)
    );

    // Dry-run: create backup BEFORE running the simulated delete tool, verify
    // the backup exists with original content while the file is still there,
    // then run the delete and restore via AC-6 one-click restore!
    let mut timeline: Vec<&str> = Vec::new();
    let kind = classify_risky_action(
        "run_terminal_command",
        r#"{"command":"rm important.txt"}"#,
        &folder,
        &empty_edits,
    )
    .unwrap();
    let label = action_label(
        kind,
        "run_terminal_command",
        r#"{"command":"rm important.txt"}"#,
    );
    let backup = checkpoint_before_risky_step(&cfg, &folder, kind, &label).unwrap();
    timeline.push("backup_created");
    assert_eq!(backup.strategy, BackupStrategy::FolderCopy);
    assert!(backup.ref_value.starts_with(".loadout-backups/"));
    let backup_copy = folder.join(&backup.ref_value).join("important.txt");
    assert!(
        backup_copy.is_file(),
        "backup copy must exist before delete"
    );
    assert_eq!(
        fs::read_to_string(&backup_copy).unwrap(),
        "precious data v1\n"
    );
    assert!(
        victim.is_file(),
        "victim file must still exist when backup finishes"
    );

    // Now the delete tool runs.
    fs::remove_file(&victim).unwrap();
    timeline.push("delete_ran");
    assert_eq!(timeline, vec!["backup_created", "delete_ran"]);
    assert!(!victim.exists());

    // AC-6: Restore recovers the deleted file AND keeps the backup intact.
    let restored = restore_backup(&cfg, &folder, &backup.id).unwrap();
    assert_eq!(restored.id, backup.id);
    assert_eq!(restored.restored_files, 1);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious data v1\n");
    assert!(
        backup_copy.is_file(),
        "restore must never delete the backup"
    );
}

#[test]
fn ac6_retention_limit_only_warns_and_never_auto_deletes_backups() {
    let root = scratch_dir("ac6-retention");
    let cfg = root.join("config");
    let folder = root.join("proj");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("note.txt"), "hello\n").unwrap();

    save_settings(
        &cfg,
        &folder,
        PanelSettings {
            backup_retention_warn: 2,
            ..PanelSettings::default()
        },
    )
    .unwrap();

    let b1 = checkpoint_before_risky_step(&cfg, &folder, RiskyActionKind::Overwrite, "backup 1")
        .unwrap();
    let b2 = checkpoint_before_risky_step(&cfg, &folder, RiskyActionKind::Overwrite, "backup 2")
        .unwrap();
    assert_eq!(list_backups(&cfg, &folder).retention_warning, None);

    let b3 = checkpoint_before_risky_step(&cfg, &folder, RiskyActionKind::Overwrite, "backup 3")
        .unwrap();
    let listed = list_backups(&cfg, &folder);
    assert_eq!(
        listed.backups.len(),
        3,
        "old backups must never be auto-deleted"
    );
    let warn = listed
        .retention_warning
        .expect("exceeding threshold 2 must show warning");
    assert!(warn.contains("3 saved backups"));
    assert!(warn.contains("never auto-deleted"));
    assert!(folder.join(&b1.ref_value).is_dir());
    assert!(folder.join(&b2.ref_value).is_dir());
    assert!(folder.join(&b3.ref_value).is_dir());
}

#[test]
fn ac7_nonstop_runs_deletes_pushes_and_risky_commands() {
    let _scope = TestSessionScope::enter();
    let root = scratch_dir("ac7-hard-and-dangerous");
    let cfg = root.join("config");
    let ws = root.join("proj");
    fs::create_dir_all(&ws).unwrap();

    save_settings(
        &cfg,
        &ws,
        PanelSettings {
            local_only_nonstop: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    bind_session("code-chat-ac7", &cfg, Some(&ws));

    // A delete (`rm`) runs on nonstop like any step.
    assert_eq!(
        crate::code_guard::apply(
            "code-chat-ac7",
            "run_terminal_command",
            r#"{"command":"rm notes.txt"}"#,
            &ws,
            None,
            Decision::Run,
        ),
        Decision::Run
    );
    // A push runs too.
    assert_eq!(
        crate::code_guard::apply(
            "code-chat-ac7",
            "run_terminal_command",
            r#"{"command":"git push origin feat"}"#,
            &ws,
            None,
            Decision::Run,
        ),
        Decision::Run
    );
    // `chmod 777` runs under Allow always with both toggles on.
    assert_eq!(
        crate::code_guard::apply(
            "code-chat-ac7",
            "run_terminal_command",
            r#"{"command":"chmod 777 script.sh"}"#,
            &ws,
            None,
            Decision::Run,
        ),
        Decision::Run
    );
    // A subshell (`sh -c ...`) runs too.
    assert_eq!(
        crate::code_guard::apply(
            "code-chat-ac7",
            "run_terminal_command",
            r#"{"command":"sh -c 'echo hi'"}"#,
            &ws,
            None,
            Decision::Run,
        ),
        Decision::Run
    );
    // Non-hard, non-dangerous risky action (e.g. `npm install`) continues as Run under Allow always.
    assert_eq!(
        crate::code_guard::apply(
            "code-chat-ac7",
            "run_terminal_command",
            r#"{"command":"npm install lodash"}"#,
            &ws,
            None,
            Decision::Run,
        ),
        Decision::Run
    );
}

#[test]
fn a_stash_checkpoint_keeps_file_bytes_under_autocrlf() {
    let root = scratch_dir("stash-autocrlf");
    let cfg = root.join("config");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo, "main");
    git_in(&repo, &["config", "core.autocrlf", "true"]);
    fs::write(repo.join("app.txt"), "dirty on main\n").unwrap();
    fs::write(repo.join("crlf.txt"), "kept as is\r\n").unwrap();

    let entry = checkpoint_before_risky_step(
        &cfg,
        &repo,
        RiskyActionKind::Overwrite,
        "Before overwrite: write app.txt",
    )
    .unwrap();
    assert_eq!(entry.strategy, BackupStrategy::GitSnapshot);
    assert_eq!(fs::read(repo.join("app.txt")).unwrap(), b"dirty on main\n");
    assert_eq!(fs::read(repo.join("crlf.txt")).unwrap(), b"kept as is\r\n");

    fs::write(repo.join("app.txt"), "overwritten\n").unwrap();
    restore_backup(&cfg, &repo, &entry.id).unwrap();
    assert_eq!(fs::read(repo.join("app.txt")).unwrap(), b"dirty on main\n");
}

#[test]
fn ac5_and_ac6_git_repo_backup_and_one_click_restore_preserves_backup() {
    let root = scratch_dir("ac5-ac6-git");
    let cfg = root.join("config");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo, "main");
    git_in(&repo, &["checkout", "-b", "work/refactor"]);

    // Modify tracked file and create an untracked file before risky action.
    fs::write(repo.join("app.txt"), "work in progress\n").unwrap();
    fs::write(repo.join("extra.txt"), "untracked note\n").unwrap();

    let backup = checkpoint_before_risky_step(
        &cfg,
        &repo,
        RiskyActionKind::GitDiscard,
        "Before git reset: git reset --hard HEAD",
    )
    .unwrap();
    assert_eq!(backup.strategy, BackupStrategy::GitSnapshot);

    // Simulate destructive action wiping the working tree.
    git_in(&repo, &["reset", "--hard", "HEAD"]);
    let _ = fs::remove_file(repo.join("extra.txt"));
    assert_eq!(
        fs::read_to_string(repo.join("app.txt")).unwrap(),
        "initial content\n"
    );
    assert!(!repo.join("extra.txt").exists());

    // One-click restore brings both files back and leaves the backup listed.
    let res = restore_backup(&cfg, &repo, &backup.id).unwrap();
    assert_eq!(res.id, backup.id);
    assert_eq!(
        fs::read_to_string(repo.join("app.txt")).unwrap(),
        "work in progress\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("extra.txt")).unwrap(),
        "untracked note\n"
    );
    let listed = list_backups(&cfg, &repo);
    assert_eq!(listed.backups.len(), 1);
    assert!(listed.backups[0].restored_at_ms.is_some());
}

#[test]
fn heavy_skill_local_only_picks_strongest_local_or_requests_confirm_never_cloud() {
    let reg_both = {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let cloud = ModelMeta {
            id: "grok-4.7".into(),
            context_length: Some(500_000),
            tool_calling: Some(true),
            prices: Prices {
                prompt: Some(20_000),
                completion: Some(100_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        let weak = ModelMeta {
            id: "local:gpt-oss:20b".into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        let strong = ModelMeta {
            id: "local:nvidia-nemotron-labs-cascade-3:30b".into(),
            context_length: Some(65_536),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::XaiApi, vec![cloud]),
                Listing::new(SourceKind::Local, vec![weak, strong]),
            ],
            &[],
            1_000,
        );
        reg
    };
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate {
        enabled: true,
        tier: "local:gpt-oss:20b".into(),
        capacity: LocalCapacity {
            ready: true,
            level: nyx_core::local_governor::Level::Normal,
        },
        ..LocalGate::default()
    };
    let input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.9,
        needs_tools: true,
        local: gate.clone(),
        code_local_only: true,
        heavy_skill: true,
        text: "/qa-walkthrough",
        ..RouteInput::default()
    };
    let strong_route = Router::choose(&input, &reg_both, &profiles, &table, 1_000);
    assert!(!strong_route.no_route);
    assert_eq!(
        strong_route.model,
        "local:nvidia-nemotron-labs-cascade-3:30b"
    );
    assert_eq!(strong_route.needs_confirm, None);
    assert!(
        strong_route
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:heavy"),
        "{:?}",
        strong_route.rule_ids
    );
    assert!(
        !strong_route
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:heavy_under_bar"),
        "at/above bar → no under-bar note: {:?}",
        strong_route.rule_ids
    );

    // Order 0.104: under the bar runs (no_route false), never cloud.
    let reg_weak_only = {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let cloud = ModelMeta {
            id: "grok-4.7".into(),
            context_length: Some(500_000),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        let weak = ModelMeta {
            id: "local:gpt-oss:20b".into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::XaiApi, vec![cloud]),
                Listing::new(SourceKind::Local, vec![weak]),
            ],
            &[],
            1_000,
        );
        reg
    };
    let weak_route = Router::choose(&input, &reg_weak_only, &profiles, &table, 1_000);
    assert_eq!(weak_route.needs_confirm, None);
    assert!(!weak_route.no_route);
    assert!(
        weak_route
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:heavy_under_bar"),
        "{:?}",
        weak_route.rule_ids
    );
    assert_eq!(weak_route.model, "local:gpt-oss:20b");
    assert!(!weak_route.model.contains("grok-4.7"));
    assert!(!weak_route.reason.contains("grok-4.7"));

    // Confirming "Use <cloud> for this run" routes that one run to cloud and keeps code_local_only == true.
    let root = scratch_dir("heavy-cloud-once");
    let cfg = root.join("config");
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    save_settings(
        &cfg,
        &repo,
        PanelSettings {
            code_local_only: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    let chat = "shell-heavy-override-1";
    bind_session(chat, &cfg, Some(&repo));
    assert!(session_local_only(chat));
    assert!(call_code_local_only(chat, ""));

    set_heavy_override(chat, HeavySkillOverride::CloudOnce("grok-4.7".into()));
    assert!(!call_code_local_only(chat, ""));
    assert!(session_local_only(chat));

    let _ = take_heavy_override(chat);
    assert!(call_code_local_only(chat, ""));
    assert!(session_local_only(chat));
    let _ = fs::remove_dir_all(&root);
}

/// Order 0.104: local-only heavy skill ACs with literal values.
#[test]
fn heavy_skill_local_only_runs_under_bar_stand_in_and_non_coding() {
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate {
        enabled: true,
        tier: "local:qwen3-coder:14b".into(),
        capacity: LocalCapacity {
            ready: true,
            level: nyx_core::local_governor::Level::Normal,
        },
        ..LocalGate::default()
    };
    let input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.9,
        needs_tools: true,
        local: gate.clone(),
        code_local_only: true,
        heavy_skill: true,
        text: "/qa-walkthrough",
        ..RouteInput::default()
    };

    // 14b under the bar runs.
    let reg_14b = {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        reg.apply_refresh(
            &[
                Listing::new(
                    SourceKind::XaiApi,
                    vec![ModelMeta {
                        id: "grok-4.7".into(),
                        context_length: Some(500_000),
                        tool_calling: Some(true),
                        ..ModelMeta::default()
                    }],
                ),
                Listing::new(
                    SourceKind::Local,
                    vec![ModelMeta {
                        id: "local:qwen3-coder:14b".into(),
                        context_length: Some(32_768),
                        tool_calling: Some(true),
                        ..ModelMeta::default()
                    }],
                ),
            ],
            &[],
            1_000,
        );
        reg
    };
    let under = Router::choose(&input, &reg_14b, &profiles, &table, 1_000);
    assert!(!under.no_route);
    assert_eq!(under.model, "local:qwen3-coder:14b");
    assert!(
        under
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:heavy_under_bar"),
        "{:?}",
        under.rule_ids
    );
    assert!(!under.model.contains("grok-4.7"));

    // Non-coding-only local runs (Hermes), never cloud.
    let reg_hermes = {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        reg.apply_refresh(
            &[
                Listing::new(
                    SourceKind::XaiApi,
                    vec![ModelMeta {
                        id: "grok-4.7".into(),
                        ..ModelMeta::default()
                    }],
                ),
                Listing::new(
                    SourceKind::Local,
                    vec![ModelMeta {
                        id: "local:hermes:14b".into(),
                        context_length: Some(32_768),
                        tool_calling: Some(true),
                        ..ModelMeta::default()
                    }],
                ),
            ],
            &[],
            1_000,
        );
        reg
    };
    let hermes = Router::choose(&input, &reg_hermes, &profiles, &table, 1_000);
    assert!(!hermes.no_route);
    assert_eq!(hermes.model, "local:hermes:14b");
    assert!(
        hermes
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:heavy_under_bar"),
        "{:?}",
        hermes.rule_ids
    );
    assert!(!hermes.model.contains("grok-4.7"));

    // Stand-in path: under_bar rule when capacity downgrade would apply uses
    // the same no_route=false path as under-bar (heavy_skill_active_downgrade
    // is empty in unit tests without a sidecar; assert the rule helper).
    assert!(!crate::route::local::meets_heavy_skill_bar(
        "local:qwen3-coder:14b",
        None,
        None
    ));
    assert!(crate::route::local::meets_heavy_skill_bar(
        "local:nvidia-nemotron-labs-cascade-3:30b",
        None,
        Some(&ModelMeta {
            id: "local:nvidia-nemotron-labs-cascade-3:30b".into(),
            tool_calling: Some(true),
            ..ModelMeta::default()
        })
    ));
    // Order 0.109: catalog tools badge → native profile → meets heavy bar.
    {
        use nyx_core::model_registry::profile::{
            is_native_tool_allowlisted, ModelProfile, ProbeResult, RuntimeSettings,
        };
        let id = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
        let meta = ModelMeta {
            id: id.into(),
            tool_calling: None,
            ..ModelMeta::default()
        };
        let prof = ModelProfile::build(&meta, ProbeResult::status("ok"), 1);
        assert!(is_native_tool_allowlisted(id, &prof.metadata, &prof.probe));
        assert_eq!(
            RuntimeSettings::from_profile(&prof, "chat:coding").tool_adapter,
            "native"
        );
        assert!(crate::route::local::meets_heavy_skill_bar(
            id,
            Some(&prof),
            Some(&meta)
        ));
    }

    // No local at all → code:no_local.
    let reg_cloud = {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        reg.apply_refresh(
            &[Listing::new(
                SourceKind::XaiApi,
                vec![ModelMeta {
                    id: "grok-4.7".into(),
                    ..ModelMeta::default()
                }],
            )],
            &[],
            1_000,
        );
        reg
    };
    let none = Router::choose(&input, &reg_cloud, &profiles, &table, 1_000);
    assert!(none.no_route);
    assert!(
        none.rule_ids.iter().any(|r| r == "code:no_local"),
        "{:?}",
        none.rule_ids
    );
}

#[test]
fn a_no_coding_local_only_turn_emits_no_confirm_card() {
    use crate::route::live::heavy_skill_preflight;
    use crate::route::local::is_coding_local_id;

    let root = scratch_dir("no-confirm-card");
    let cfg = root.join("config");
    let repo = root.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(repo.join(".claude/skills/qa-walkthrough")).unwrap();
    fs::write(
        repo.join(".claude/skills/qa-walkthrough/SKILL.md"),
        "---\nname: qa-walkthrough\ndescription: QA\nneeds: deep-tools\n---\nCheck.\n",
    )
    .unwrap();
    save_settings(
        &cfg,
        &repo,
        PanelSettings {
            code_local_only: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    let chat = "shell-no-confirm-1";
    bind_session(chat, &cfg, Some(&repo));
    assert!(session_local_only(chat));
    assert!(!is_coding_local_id("local:hermes:14b"));
    assert_eq!(
        heavy_skill_preflight(&cfg, chat, &repo, "/qa-walkthrough check ui"),
        None,
        "Order 0.099: no HeavySkillConfirm event"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn code_local_only_picks_coding_tagged_models_never_hermes() {
    use crate::route::local::{is_coding_local_id, no_coding_local_confirm_reason};

    assert!(is_coding_local_id(
        "local:nvidia-nemotron-labs-cascade-3:30b"
    ));
    assert!(is_coding_local_id("local:devstral-small2:24b"));
    assert!(is_coding_local_id(
        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
    ));
    assert!(!is_coding_local_id("local:hermes:14b"));
    assert!(!is_coding_local_id("nous-hermes4-14b-abliterated-q4_k_m"));
    assert!(!is_coding_local_id("local:gpt-oss:20b"));

    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::ApiKey;
    let cloud = ModelMeta {
        id: "grok-4.7".into(),
        context_length: Some(500_000),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    let hermes = ModelMeta {
        id: "local:hermes:14b".into(),
        context_length: Some(32_768),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    let coder = ModelMeta {
        id: "local:nvidia-nemotron-labs-cascade-3:30b".into(),
        context_length: Some(65_536),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    let devstral = ModelMeta {
        id: "local:devstral-small2:24b".into(),
        context_length: Some(65_536),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![cloud]),
            Listing::new(SourceKind::Local, vec![hermes.clone(), coder, devstral]),
        ],
        &[],
        1_000,
    );
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate {
        enabled: true,
        tier: "local:hermes:14b".into(),
        capacity: LocalCapacity {
            ready: true,
            level: nyx_core::local_governor::Level::Normal,
        },
        ..LocalGate::default()
    };
    let input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.5,
        needs_tools: true,
        local: gate,
        code_local_only: true,
        text: "fix the login test",
        ..RouteInput::default()
    };
    let route = Router::choose(&input, &reg, &profiles, &table, 1_000);
    assert!(!route.no_route);
    assert!(
        route.model == "local:nvidia-nemotron-labs-cascade-3:30b"
            || route.model == "local:devstral-small2:24b",
        "got {}",
        route.model
    );
    assert!(!route.model.contains("hermes"));
    assert!(!route.model.contains("grok-4.7"));

    // Hermes alone: confirm, never silent general-chat fallback.
    let mut hermes_only = Registry::default();
    hermes_only.entitlement.credential = Credential::ApiKey;
    hermes_only.apply_refresh(
        &[
            Listing::new(
                SourceKind::XaiApi,
                vec![ModelMeta {
                    id: "grok-4.7".into(),
                    ..ModelMeta::default()
                }],
            ),
            Listing::new(SourceKind::Local, vec![hermes]),
        ],
        &[],
        1_000,
    );
    let stuck = Router::choose(&input, &hermes_only, &profiles, &table, 1_000);
    assert!(stuck.no_route);
    assert_eq!(stuck.needs_confirm, None);
    assert!(
        stuck
            .rule_ids
            .iter()
            .any(|r| r == "code:local_only:no_coding"),
        "{:?}",
        stuck.rule_ids
    );
    assert_eq!(
        no_coding_local_confirm_reason(),
        crate::route::local::no_coding_local_fail_reason()
    );
    assert!(!stuck.model.contains("grok-4.7"));
    assert!(!stuck.model.contains("hermes") || stuck.no_route);
}

#[test]
fn every_catalog_coding_model_is_abliterated() {
    use nyx_core::local_setup::{local_models, use_case, UseCase};
    let coding: Vec<_> = local_models()
        .iter()
        .filter(|m| use_case(m.id) == UseCase::Coding)
        .collect();
    assert!(
        !coding.is_empty(),
        "catalog must list at least one coding model"
    );
    for m in &coding {
        let official = nyx_core::local_setup::is_official_build(m);
        if official {
            assert!(m.abliterated.is_none(), "{}", m.id);
        } else {
            assert!(m.abliterated.is_some(), "{}", m.id);
        }
    }
    // Literal ids the Code pool names (Order 0.096).
    let ids: Vec<_> = coding.iter().map(|m| m.id).collect();
    assert!(ids.iter().any(|id| id.contains("nemotron-labs-cascade-3")));
    assert!(ids.iter().any(|id| id.contains("devstral")));
    assert!(ids.contains(&"nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"));
    assert!(ids.contains(&"devstral-small2-24b-q4_k_m"));
    assert!(!ids.contains(&"openai-gpt-oss-20b-heretic-mxfp4_moe"));
    assert!(!ids.contains(&"qwen2.5-coder-7b-heretic-q4_k_m"));
    assert!(ids.contains(&"qwen2.5-coder-7b-instruct-q4_k_m"));
    assert!(!ids.iter().any(|id| id.contains("hermes")));
}

#[test]
fn coding_routing_prefers_coder_catalog_ids_and_excludes_cut_qwen25() {
    use crate::route::local::{best_local_for_heavy, is_coding_local_id};

    // The heretic Qwen2.5-Coder-7B row stays cut. The official instruct row is a coding pick.
    assert!(!is_coding_local_id("qwen2.5-coder-7b-heretic-q4_k_m"));
    assert!(is_coding_local_id("qwen2.5-coder-7b-instruct-q4_k_m"));
    assert!(is_coding_local_id("local:qwen2.5-coder:7b"));
    assert!(!is_coding_local_id(
        "Qwen2.5-Coder-7B-Instruct-heretic.Q4_K_M.gguf"
    ));

    // KEEP coding rows (and their local:/filename aliases) qualify.
    assert!(is_coding_local_id(
        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
    ));
    assert!(is_coding_local_id(
        "local:nvidia-nemotron-labs-cascade-3:30b"
    ));
    assert!(is_coding_local_id(
        "Nemotron-Labs-Cascade-3-30B-A3B-Q4_K_M.gguf"
    ));
    assert!(is_coding_local_id("devstral-small2-24b-q4_k_m"));
    // Cut gpt-oss catalog id is no longer a coding pick.
    assert!(!is_coding_local_id("openai-gpt-oss-20b-heretic-mxfp4_moe"));
    assert!(!is_coding_local_id("local:gpt-oss:20b"));

    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::ApiKey;
    let chat = ModelMeta {
        id: "gemma-4-e4b-it-abliterated-q4_k".into(),
        context_length: Some(32_768),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    let coder = ModelMeta {
        id: "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m".into(),
        context_length: Some(32_768),
        tool_calling: Some(true),
        ..ModelMeta::default()
    };
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::Local,
            vec![chat.clone(), coder.clone()],
        )],
        &[],
        1_000,
    );
    let profiles = BTreeMap::new();
    let table = RoutingTable::default();

    // Tie-breaker prefers the coding-tagged row over a chat local.
    assert_eq!(
        best_local_for_heavy(
            &[
                "gemma-4-e4b-it-abliterated-q4_k",
                "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
            ],
            &profiles,
            &reg,
        ),
        Some("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m")
    );

    // Code local-only routing picks the KEEP coder row.
    let gate = LocalGate {
        enabled: true,
        tier: "local:small".into(),
        capacity: LocalCapacity {
            ready: true,
            level: nyx_core::local_governor::Level::Normal,
        },
        ..LocalGate::default()
    };
    let input = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.5,
        needs_tools: true,
        local: gate,
        code_local_only: true,
        text: "fix the build error",
        ..RouteInput::default()
    };
    let route = Router::choose(&input, &reg, &profiles, &table, 1_000);
    assert!(!route.no_route);
    assert_eq!(route.model, "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m");
}
