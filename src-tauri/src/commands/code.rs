//! Project chat, project and ship IPC commands.

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Emitter, Manager, State};

use crate::{
    change_settings, code, code_activity, code_conflict, code_keep, code_locate, code_range,
    code_rollback, code_runs, code_ship, current, lead, off_main, off_main_in_turn, projects,
    ship_gate, turns, vstack_sync, workspace, workspace_of, ShellSettings, ShellState,
};

/// Project chat: the project list and which project is open.
#[tauri::command]
pub(crate) async fn code_projects(
    state: State<'_, ShellState>,
) -> Result<projects::CodeProjects, String> {
    let (dir, bound) = (state.config_dir.clone(), current(&state).workspace);
    off_main(move || projects::listing(&dir, &bound)).await?
}

/// Project chat: the session's saved plan, as last shown or as the person
/// edited it. `None` for a session with no plan.
#[tauri::command]
pub(crate) async fn code_session_plan(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<String>, String> {
    let dir = state.config_dir.clone();
    off_main(move || lead::read_plan(&dir, &conversation_id)).await
}

/// Project chat: where this session left off (`checkpoint.json`), or `None`
/// when no checkpoint exists or the chat has no project attached.
#[tauri::command]
pub(crate) async fn code_session_left(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<code_keep::LeftOff>, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        projects::chat::folder(&dir, &conversation_id)?;
        code_keep::read(&dir, &conversation_id)
    })
    .await
}

/// Project chat: builds and notes the resume prompt for `conversation_id` as
/// untyped text so saved plan/todo references never expand `@` mentions.
#[tauri::command]
pub(crate) async fn code_session_resume(
    app: AppHandle,
    conversation_id: String,
) -> Result<String, String> {
    off_main_in_turn(move || {
        let (config, _) = chat_project(&app.state::<ShellState>(), &conversation_id)?;
        code_resume_noted(&config, &conversation_id)
    })
    .await?
}

/// Project chat's resume prompt for `conversation_id`, noted with the chat
/// as typed by no one: it is built from the session's plan and to-dos,
/// which the model wrote.
pub(crate) fn code_resume_noted(
    config_dir: &Path,
    conversation_id: &str,
) -> Result<String, String> {
    let left = code_keep::read(config_dir, conversation_id)
        .ok_or("This session has no checkpoint to resume.")?;
    let prompt = code_keep::resume_prompt(&left);
    turns::note_sent(
        config_dir,
        conversation_id,
        &prompt,
        &nyx_core::Typed::nothing(),
    )?;
    Ok(prompt)
}

/// True when `dir` (or an ancestor) has a `.git` directory or gitdir file.
fn is_git_repo(dir: &Path) -> bool {
    dir.ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
}

const NO_GIT_BRANCH: &str = "Branch comparison requires a git repository.";
const CHECKPOINT_BASE_LABEL: &str = "saved steps (no git)";

/// Project chat: mark the start of an agent turn, for the "Last turn" diff range.
/// With `conversation_id`, in the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_turn_mark(
    state: State<'_, ShellState>,
    conversation_id: Option<String>,
) -> Result<(), String> {
    let dir = range_dir(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || {
        if is_git_repo(&dir) {
            code_range::mark_turn(&config, &dir)
        } else if let Some(conv) = conversation_id.as_deref() {
            let _guard = nyx_agent::perm::ConfigGuard::set(&config);
            nyx_agent::checkpoint_mark_turn(conv)
        } else {
            Ok(())
        }
    })
    .await?
}

/// Project chat: the files a diff range changed, read only. With
/// `conversation_id`, in the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_range_changes(
    state: State<'_, ShellState>,
    range: code_range::Range,
    conversation_id: Option<String>,
) -> Result<code_range::Changes, String> {
    let dir = range_dir(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || range_changes_for(&config, &dir, range, conversation_id.as_deref())).await?
}

fn range_changes_for(
    config: &Path,
    dir: &Path,
    range: code_range::Range,
    conversation_id: Option<&str>,
) -> Result<code_range::Changes, String> {
    if is_git_repo(dir) {
        let mut out = code_range::changes(config, dir, range)?;
        if let Some(conv) = conversation_id {
            let _guard = nyx_agent::perm::ConfigGuard::set(config);
            let steps = nyx_agent::latest_step_for_files(conv, dir);
            for file in &mut out.files {
                file.rewind_step = steps.get(&file.path).copied();
            }
        }
        return Ok(out);
    }
    if range == code_range::Range::Branch {
        return Err(NO_GIT_BRANCH.into());
    }
    let Some(conv) = conversation_id else {
        return Ok(code_range::Changes {
            files: Vec::new(),
            more: false,
            base: Some(CHECKPOINT_BASE_LABEL.into()),
        });
    };
    let _guard = nyx_agent::perm::ConfigGuard::set(config);
    let mut rows = nyx_agent::checkpoint_changes(conv, dir);
    let more = rows.len() > code::FILES_CAP;
    rows.truncate(code::FILES_CAP);
    let files = rows
        .into_iter()
        .map(|row| code::Changed {
            path: row.path,
            status: row.status,
            staged: false,
            rewind_step: Some(row.step),
        })
        .collect();
    Ok(code_range::Changes {
        files,
        more,
        base: Some(CHECKPOINT_BASE_LABEL.into()),
    })
}

/// Project chat: one file's diff in a diff range, read only. With
/// `conversation_id`, in the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_range_diff(
    state: State<'_, ShellState>,
    path: String,
    range: code_range::Range,
    conversation_id: Option<String>,
) -> Result<code::Diff, String> {
    let dir = range_dir(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || {
        if is_git_repo(&dir) {
            code_range::diff(&config, &dir, &path, range)
        } else if range == code_range::Range::Branch {
            Err(NO_GIT_BRANCH.into())
        } else if let Some(conv) = conversation_id.as_deref() {
            let _guard = nyx_agent::perm::ConfigGuard::set(&config);
            let (text, cut) = nyx_agent::checkpoint_diff(conv, &dir, &path)?;
            Ok(code::Diff { path, text, cut })
        } else {
            Err("No saved steps for this chat.".into())
        }
    })
    .await?
}

const TURN_RUNS: &str = "Wait for the reply to finish, then try again.";
const NO_CHAT_PROJECT: &str = "Attach a project to this chat first.";

/// The app's folder, or the chat's own: a chat that lost its project
/// never falls back to the app's.
fn range_dir(state: &ShellState, conversation_id: Option<&str>) -> Result<PathBuf, String> {
    match conversation_id {
        Some(id) => crate::own_folder(state, id).ok_or_else(|| NO_CHAT_PROJECT.to_string()),
        None => Ok(workspace(state)),
    }
}

/// Chat's Changes sheet: put one file back as the last turn found it. Only
/// in a chat with a project attached, and never while its turn runs.
#[tauri::command]
pub(crate) async fn code_range_undo(
    state: State<'_, ShellState>,
    path: String,
    conversation_id: String,
) -> Result<(), String> {
    let (config, dir) = chat_project(&state, &conversation_id)?;
    off_main(move || {
        if is_git_repo(&dir) {
            code_range::undo(&config, &dir, &path)
        } else {
            let _guard = nyx_agent::perm::ConfigGuard::set(&config);
            nyx_agent::checkpoint_undo_file(&conversation_id, &dir, &path).map(|_| ())
        }
    })
    .await?
}

/// Chat's Changes sheet: keep one file as it is, so it leaves the list.
#[tauri::command]
pub(crate) async fn code_range_keep(
    state: State<'_, ShellState>,
    path: String,
    conversation_id: String,
) -> Result<(), String> {
    let (config, dir) = chat_project(&state, &conversation_id)?;
    off_main(move || {
        if is_git_repo(&dir) {
            code_range::keep(&config, &dir, &path)
        } else {
            let _guard = nyx_agent::perm::ConfigGuard::set(&config);
            nyx_agent::checkpoint_keep_file(&conversation_id, &dir, &path)
        }
    })
    .await?
}

/// Chat's Changes sheet: accept or reject one hunk of a file's last-turn
/// diff. `hunk` is its text as `code_range_diff` gave it.
#[tauri::command]
pub(crate) async fn code_range_hunk(
    state: State<'_, ShellState>,
    path: String,
    hunk: String,
    choice: code_range::HunkChoice,
    conversation_id: String,
) -> Result<(), String> {
    let (config, dir) = chat_project(&state, &conversation_id)?;
    off_main(move || code_range::hunk(&config, &dir, &path, &hunk, choice)).await?
}

/// Chat's Changes sheet: put every file back as the last turn found it, and
/// say which were left alone and where the undone files are kept.
#[tauri::command]
pub(crate) async fn code_range_undo_all(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<code_range::Undone, String> {
    let (config, dir) = chat_project(&state, &conversation_id)?;
    off_main(move || {
        if is_git_repo(&dir) {
            code_range::undo_all(&config, &dir)
        } else {
            let _guard = nyx_agent::perm::ConfigGuard::set(&config);
            let (left, undo_step) = nyx_agent::checkpoint_undo_all(&conversation_id, &dir)?;
            Ok(code_range::Undone {
                left,
                kept: undo_step.map(|step| PathBuf::from(format!("/rewind step {step}"))),
            })
        }
    })
    .await?
}

/// Chat's Changes sheet: the steps `/rewind step` lists, oldest first.
#[tauri::command]
pub(crate) async fn code_rewind_steps(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Vec<nyx_agent::StepInfo>, String> {
    let config = state.config_dir.clone();
    off_main(move || rewind_steps(&config, &conversation_id)).await
}

/// Chat's Changes sheet: `/rewind step <n>`, once the person said yes.
#[tauri::command]
pub(crate) async fn code_rewind_restore(
    state: State<'_, ShellState>,
    conversation_id: String,
    step: u64,
) -> Result<String, String> {
    let (config, _) = chat_project(&state, &conversation_id)?;
    off_main(move || rewind_restore(&config, &conversation_id, step)).await?
}

fn rewind_steps(config_dir: &Path, conversation_id: &str) -> Vec<nyx_agent::StepInfo> {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    nyx_agent::list_steps(conversation_id)
}

fn rewind_restore(config_dir: &Path, conversation_id: &str, step: u64) -> Result<String, String> {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    nyx_agent::restore_step(conversation_id, step)
}

/// The config folder and the folder of the project attached to the chat.
fn chat_project(state: &ShellState, conversation_id: &str) -> Result<(PathBuf, PathBuf), String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(TURN_RUNS.into());
    }
    let dir = projects::chat::folder(&state.config_dir, conversation_id).ok_or(NO_CHAT_PROJECT)?;
    Ok((state.config_dir.clone(), dir))
}

/// The lines around a `path:line` that command output named, read only. With
/// `conversation_id`, for the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_file_range(
    state: State<'_, ShellState>,
    path: String,
    line: usize,
    conversation_id: Option<String>,
) -> Result<code_locate::Excerpt, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    off_main(move || code_locate::excerpt(&dir, &path, line)).await?
}

/// Opens a `path:line` that command output named in the person's own editor.
#[tauri::command]
pub(crate) async fn code_open_editor(
    state: State<'_, ShellState>,
    path: String,
    line: usize,
    column: Option<usize>,
    conversation_id: Option<String>,
) -> Result<(), String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    off_main(move || code_locate::open_in_editor(&dir, &path, line, column)).await?
}

/// Project chat: the test command to show. With `conversation_id`, for the
/// folder that session works in.
#[tauri::command]
pub(crate) async fn code_test_plan(
    state: State<'_, ShellState>,
    command: Option<String>,
    conversation_id: Option<String>,
    shared: Option<bool>,
) -> Result<code_runs::Plan, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || {
        if shared.unwrap_or(false) {
            code_runs::plan_chat(
                &config,
                &dir,
                command.as_deref(),
                conversation_id.as_deref(),
            )
        } else {
            code_runs::plan(&config, &dir, command.as_deref())
        }
    })
    .await?
}

/// Project chat: run the test command, with no confirm. With `conversation_id`,
/// in the folder that session works in. A run in a git repository that
/// leaves the files as it found them is kept as the project's last test run.
#[tauri::command]
pub(crate) async fn code_test_run(
    app: AppHandle,
    state: State<'_, ShellState>,
    command: String,
    conversation_id: Option<String>,
) -> Result<code_runs::RunResult, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || {
        let ticket = nyx_agent::edit_verify::begin_chat_test(conversation_id.as_deref(), &dir);
        let result = code_runs::run(&config, &dir, &command, |chunk| {
            let _ = app.emit(
                code_runs::RUN_EVENT,
                code_runs::RunChunk {
                    text: chunk.to_string(),
                    done: false,
                    exit: None,
                    cut: false,
                },
            );
        });
        if let Ok(done) = &result {
            ticket.finish(&done.command, done.exit == 0, done.changed_files);
            let _ = app.emit(
                code_runs::RUN_EVENT,
                code_runs::RunChunk {
                    text: String::new(),
                    done: true,
                    exit: Some(done.exit),
                    cut: done.cut,
                },
            );
        }
        result
    })
    .await?
}

/// Project chat: what a push or "Open PR into" would run, or why it won't.
/// With `conversation_id`, the agent window's Tasks panel: the push of the
/// commit made there, in the session's folder, after every check of the
/// push.
#[tauri::command]
pub(crate) async fn code_ship_plan(
    state: State<'_, ShellState>,
    action: code_ship::Action,
    conversation_id: Option<String>,
) -> Result<code_ship::Plan, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || match conversation_id {
        Some(id) => ship_gate::push_plan(&config, &dir, &id, &cfg, action),
        None => code_ship::plan(&config, &dir, &cfg, action),
    })
    .await
}

/// Project chat: push the current branch or open its PR, through the push guard,
/// with no confirm. `command`, when given, must be the command the page
/// showed. With `conversation_id`, the Tasks panel's push of the commit made
/// there, or its PR: every check runs again.
#[tauri::command]
pub(crate) async fn code_ship_run(
    state: State<'_, ShellState>,
    action: code_ship::Action,
    command: Option<String>,
    conversation_id: Option<String>,
) -> Result<code_ship::Shipped, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || match conversation_id {
        Some(id) => ship_gate::push(&config, &dir, &id, &cfg, action, command.as_deref()),
        None => code_ship::ship(&config, &dir, &cfg, action, command.as_deref()),
    })
    .await?
}

/// Project chat: make and check out a branch the guard counts as the app's own.
/// With `conversation_id`, in that session's folder.
#[tauri::command]
pub(crate) async fn code_new_branch(
    state: State<'_, ShellState>,
    name: String,
    conversation_id: Option<String>,
) -> Result<String, String> {
    let dir = crate::workspace_for_code_cmd(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || code_ship::new_branch(&config, &dir, &cfg, &name)).await?
}

/// Chat's Ship card: the branch's newest commits, for Revert. Read only.
#[tauri::command]
pub(crate) async fn code_revert_list(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Vec<code_rollback::Commit>, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    off_main(move || code_rollback::commits(&dir, code_rollback::SHOW)).await
}

/// Chat's Ship card: what reverting `sha` would run, and why it won't when it
/// won't. Read only.
#[tauri::command]
pub(crate) async fn code_revert_plan(
    state: State<'_, ShellState>,
    conversation_id: String,
    sha: String,
) -> Result<code_rollback::RevertPlan, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || ship_gate::revert_plan(&config, &dir, &conversation_id, &cfg, &sha)).await
}

/// Chat's Ship card: back up the branch, revert `sha` as a new commit and
/// push it. `confirmed` must be true and `seen` what the confirm showed.
#[tauri::command]
pub(crate) async fn code_revert_run(
    state: State<'_, ShellState>,
    conversation_id: String,
    sha: String,
    confirmed: bool,
    seen: code_rollback::Seen,
) -> Result<code_rollback::Reverted, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || {
        ship_gate::revert(
            &config,
            &dir,
            &conversation_id,
            &cfg,
            &sha,
            confirmed,
            &seen,
        )
    })
    .await?
}

/// Chat's Ship card and its badge: the files in conflict. Read only.
#[tauri::command]
pub(crate) async fn code_conflicts(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<code_conflict::Conflicts, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    off_main(move || code_conflict::list(&dir)).await?
}

/// Chat's Ship card: write our version of a file in conflict, theirs, or the
/// one with both and the markers.
#[tauri::command]
pub(crate) async fn code_conflict_pick(
    state: State<'_, ShellState>,
    conversation_id: String,
    path: String,
    pick: code_conflict::Pick,
) -> Result<code_conflict::Picked, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    let config = state.config_dir.clone();
    off_main(move || ship_gate::conflict_pick(&config, &dir, &conversation_id, &path, pick)).await?
}

/// Chat's Ship card: stage a file in conflict as it is now.
#[tauri::command]
pub(crate) async fn code_conflict_resolved(
    state: State<'_, ShellState>,
    conversation_id: String,
    path: String,
) -> Result<code_conflict::Conflicts, String> {
    let dir = crate::workspace_for_code_cmd(&state, Some(&conversation_id))?;
    off_main(move || ship_gate::conflict_resolved(&dir, &conversation_id, &path)).await?
}

/// Project chat: this project's newest pushes, PRs, branches and blocked attempts.
/// With `conversation_id`, of the project that session works in.
#[tauri::command]
pub(crate) async fn code_activity_list(
    state: State<'_, ShellState>,
    conversation_id: Option<String>,
) -> Result<Vec<code_activity::Entry>, String> {
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    off_main(move || code_activity::list_for(&config, &dir, code_activity::SHOW)).await
}

/// Settings → Code → Pushes and PRs.
#[tauri::command]
pub(crate) fn get_code_ship(state: State<'_, ShellState>) -> code_ship::CodeShip {
    current(&state).code_ship
}

#[tauri::command]
pub(crate) async fn save_code_ship(
    app: AppHandle,
    ship: code_ship::CodeShip,
) -> Result<code_ship::CodeShip, String> {
    let ship = code_ship::checked(ship)?;
    off_main_in_turn(move || {
        let next = change_settings(&app.state::<ShellState>(), |now| {
            Ok(ShellSettings {
                code_ship: ship,
                ..now
            })
        })?;
        Ok(next.code_ship)
    })
    .await?
}

/// Settings → Code → vstack skills: active version/commit, last sync time,
/// and manual Sync now trigger.
#[tauri::command]
pub(crate) async fn vstack_sync_status(
    state: State<'_, ShellState>,
) -> Result<nyx_core::vstack_sync::VstackStatus, String> {
    let dir = state.config_dir.clone();
    off_main(move || vstack_sync::status(&dir)).await
}

#[tauri::command]
pub(crate) async fn vstack_sync_now(
    state: State<'_, ShellState>,
) -> Result<nyx_core::vstack_sync::VstackStatus, String> {
    let dir = state.config_dir.clone();
    off_main(move || vstack_sync::sync_now(&dir)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewind_step_is_listed_and_its_restore_can_be_undone() {
        let root =
            std::env::temp_dir().join(format!("nyx-code-rewind-steps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, work) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&work).expect("folder");
        let id = "shell-rewind-steps";
        let file = work.join("notes.txt");
        std::fs::write(&file, "before").expect("seed");
        assert_eq!(rewind_steps(&config, id), []);
        {
            let _config = nyx_agent::perm::ConfigGuard::set(&config);
            nyx_agent::begin_step(id).expect("step");
            nyx_agent::before_write(&file).expect("copy");
        }
        std::fs::write(&file, "after").expect("edit");

        let steps = rewind_steps(&config, id);
        assert_eq!(steps.iter().map(|s| s.step).collect::<Vec<_>>(), [1]);
        assert!(steps[0].files[0].ends_with("notes.txt"), "{steps:?}");
        // The names the window reads.
        let sent = serde_json::to_value(&steps[0]).expect("json");
        assert!(
            sent["createdAt"].as_u64().is_some_and(|at| at > 0),
            "{sent}"
        );
        assert!(sent["partial"].is_null(), "{sent}");

        let said = rewind_restore(&config, id, 1).expect("restore");
        assert!(said.contains("Undo with /rewind step 2"), "{said}");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "before");
        rewind_restore(&config, id, 2).expect("undo the restore");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "after");
        assert!(rewind_restore(&config, id, 99).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn non_git_range_changes_use_file_checkpoints_and_link_rewind_steps() {
        let root =
            std::env::temp_dir().join(format!("nyx-code-nogit-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, work) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&work).expect("folder");
        let id = "shell-nogit-changes";
        let file = work.join("notes.txt");
        std::fs::write(&file, "before\n").expect("seed");
        {
            let _config = nyx_agent::perm::ConfigGuard::set(&config);
            nyx_agent::checkpoint_mark_turn(id).expect("mark");
            nyx_agent::begin_step(id).expect("step");
            nyx_agent::before_write(&file).expect("copy");
        }
        std::fs::write(&file, "after\n").expect("edit");

        let changes =
            range_changes_for(&config, &work, code_range::Range::Turn, Some(id)).expect("changes");
        assert_eq!(changes.base.as_deref(), Some(CHECKPOINT_BASE_LABEL));
        assert_eq!(changes.files.len(), 1, "{changes:?}");
        assert_eq!(changes.files[0].path, "notes.txt");
        assert_eq!(changes.files[0].status, "modified");
        assert_eq!(changes.files[0].rewind_step, Some(1));

        let branch_err = range_changes_for(&config, &work, code_range::Range::Branch, Some(id))
            .expect_err("branch diff should fail without git");
        assert_eq!(branch_err, NO_GIT_BRANCH);
        let _ = std::fs::remove_dir_all(root);
    }
}
