//! Code tab, project, terminal, deploy, and ship IPC commands.

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Emitter, Manager, State};

use crate::{
    code, code_activity, code_deploy, code_files, code_keep, code_range, code_runs, code_secrets,
    code_ship, code_term, current, fleet, lead, off_main, projects, settings, ship_gate, turns,
    vstack_sync, workspace, workspace_of, ShellSettings, ShellState,
};

/// Code tab: the project list and which project is open.
#[tauri::command]
pub(crate) async fn code_projects(
    state: State<'_, ShellState>,
) -> Result<projects::CodeProjects, String> {
    let (dir, bound) = (state.config_dir.clone(), current(&state).workspace);
    off_main(move || projects::listing(&dir, &bound)).await?
}

const CODE_SWITCH_BUSY: &str =
    "A test run or deploy is still going. Stop it or wait for it to end, then switch projects.";

/// Opens `folder` as the project the app works in, as `/project bind` does,
/// and answers with the list again.
fn open_code_project(state: &ShellState, folder: &str) -> Result<projects::CodeProjects, String> {
    if folder.trim().is_empty() {
        return Err("Pick a folder to open.".into());
    }
    let bound = current(state).workspace;
    if code_runs::running() && !projects::is_open(folder, &bound) {
        return Err(CODE_SWITCH_BUSY.into());
    }
    let old_dir = workspace(state);
    let done = projects::run(
        &state.config_dir,
        &bound,
        projects::Op::Bind(folder.to_string()),
    )?;
    let path = done.workspace.unwrap_or_else(|| bound.clone());
    let next = ShellSettings {
        workspace: path.clone(),
        ..current(state)
    };
    settings::save(&state.config_dir, &next)?;
    let keep = next.code_ship.activity_keep;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    // The terminal's shell was started in the old folder: it ends with the
    // switch, as it does in the cabin.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if !projects::is_open(&path, &bound) && code_term::close(code_term::global()) {
        code_term::log(&state.config_dir, &old_dir, "Closed the terminal.", keep);
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = (old_dir, keep);
    // Local open: pick up origin URL and preferred branch; never check out.
    // Do not overwrite a user branch override (`force: false`).
    let linked = nyx_code::link::inspect_local(Path::new(&path), None);
    let _ = projects::apply_link(
        &state.config_dir,
        &path,
        linked.remote_url.as_deref(),
        Some(linked.preferred_branch.as_str()),
        false,
    );
    projects::listing(&state.config_dir, &path)
}

/// Code tab: switch to a project from the list, or open a folder by path.
#[tauri::command]
pub(crate) async fn code_project_open(
    app: AppHandle,
    path: String,
) -> Result<projects::CodeProjects, String> {
    off_main(move || open_code_project(&app.state::<ShellState>(), &path)).await?
}

/// Code tab: Open folder. The system picker, then that folder opens; `None`
/// when the picker was closed.
#[tauri::command]
pub(crate) async fn code_project_pick(
    app: AppHandle,
) -> Result<Option<projects::CodeProjects>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        off_main(move || {
            let picked = app
                .dialog()
                .file()
                .set_title("Open a project folder")
                .blocking_pick_folder()
                .and_then(|p| p.into_path().ok());
            match picked {
                Some(dir) => {
                    open_code_project(&app.state::<ShellState>(), &dir.to_string_lossy()).map(Some)
                }
                None => Ok(None),
            }
        })
        .await?
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err(crate::attach::NO_PICKER.into())
    }
}

/// Code tab: New project. Makes it under the work root and opens it.
#[tauri::command]
pub(crate) async fn code_project_new(
    app: AppHandle,
    name: String,
) -> Result<projects::CodeProjects, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        let dir = projects::create(&state.config_dir, &name)?;
        open_code_project(&state, &dir)
    })
    .await?
}

/// Code tab: link a remote git URL (clone under the work root) and open it.
/// Uses the saved GitHub PAT for HTTPS github.com clones only; never returns
/// the token. Existing local folders are reused, never wiped.
#[tauri::command]
pub(crate) async fn code_project_link_remote(
    app: AppHandle,
    url: String,
    preferred_branch: Option<String>,
) -> Result<projects::CodeProjects, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        let token = nyx_agent::route::providers::named_key(
            &state.config_dir,
            nyx_agent::route::providers::NamedKey::GithubToken,
        )
        .ok()
        .flatten();
        let work_root = PathBuf::from(nyx_core::cabin_work_root(
            cfg!(windows),
            std::env::var("HOME").ok().as_deref(),
            std::env::var("USERPROFILE").ok().as_deref(),
        ));
        let linked = nyx_code::link::link_remote(
            &url,
            &work_root,
            token.as_deref().map(String::as_str),
            preferred_branch.as_deref(),
        )?;
        drop(token);
        let _ = open_code_project(&state, &linked.path)?;
        projects::apply_link(
            &state.config_dir,
            &linked.path,
            linked.remote_url.as_deref(),
            Some(linked.preferred_branch.as_str()),
            true,
        )?;
        let _ = linked.note;
        projects::listing(&state.config_dir, &linked.path)
    })
    .await?
}

/// Code tab: set or clear the open project's preferred working branch.
#[tauri::command]
pub(crate) async fn code_project_set_branch(
    app: AppHandle,
    project_id: String,
    branch: Option<String>,
) -> Result<projects::CodeProjects, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        projects::set_preferred_branch(&state.config_dir, &project_id, branch.as_deref())?;
        let bound = current(&state).workspace;
        projects::listing(&state.config_dir, &bound)
    })
    .await?
}

/// Code tab: discovered repo rules for the open project (918.5 handoff shape).
#[tauri::command]
pub(crate) async fn code_project_rules(
    state: State<'_, ShellState>,
) -> Result<nyx_agent::RepoRulesBundle, String> {
    let (dir, bound) = (state.config_dir.clone(), current(&state).workspace);
    off_main(move || {
        if bound.trim().is_empty() {
            return Err("Open a project first.".into());
        }
        let path = PathBuf::from(&bound);
        let nodes = projects::load(&dir).unwrap_or_default();
        let node = nodes.iter().find(|n| {
            n.kind == nyx_core::ProjectKind::Project && projects::is_open(&n.path, &bound)
        });
        let project_id = node.map(|n| n.id.as_str()).unwrap_or("");
        let override_branch = node.and_then(|n| n.preferred_branch.as_deref());
        let remote = node
            .and_then(|n| n.remote_url.clone())
            .or_else(|| nyx_code::link::remote_url(&path));
        let has_beta = nyx_code::link::has_beta(&path);
        let default_branch = nyx_code::ship::default_branch(&path);
        let repo = nyx_code::repo::repo(&path);
        Ok(nyx_agent::discover_repo_rules(
            &path,
            nyx_agent::RepoRulesInput {
                project_id,
                remote_url: remote.as_deref(),
                preferred_branch: override_branch,
                active_branch: repo.branch.as_deref(),
                default_branch: default_branch.as_deref(),
                has_beta,
                sync: repo.is_repo.then_some(nyx_agent::RepoSync {
                    ahead: repo.ahead,
                    behind: repo.behind,
                    upstream: repo.upstream.clone(),
                }),
            },
        ))
    })
    .await?
}

/// Code tab: recent Claude Code sessions that match the open workspace.
#[tauri::command]
pub(crate) async fn claude_sessions_list(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_code::claude_import::ClaudeSessionRow>, String> {
    let workspace = current(&state).workspace;
    // off_main wraps T; return the Vec directly (same shape as list_connectors).
    off_main(move || {
        let Some(dir) = fleet::claude_dir() else {
            return Vec::new();
        };
        nyx_code::claude_import::list_sessions(&dir, &workspace, false)
    })
    .await
}

/// Code tab: import one Claude Code session JSONL into sanitized context.
#[tauri::command]
pub(crate) async fn claude_session_import(
    path: String,
) -> Result<nyx_code::claude_import::ClaudeImport, String> {
    off_main(move || {
        let Some(dir) = fleet::claude_dir() else {
            return Err("Claude Code isn't on this computer.".into());
        };
        nyx_code::claude_import::import_session(Path::new(&path), &dir)
    })
    .await?
}

/// Code tab: pick a Claude Code `.jsonl` under `~/.claude/projects/` and import it.
#[tauri::command]
pub(crate) async fn claude_session_pick(
    app: AppHandle,
) -> Result<Option<nyx_code::claude_import::ClaudeImport>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        off_main(move || {
            let Some(dir) = fleet::claude_dir() else {
                return Err("Claude Code isn't on this computer.".into());
            };
            let projects = dir.join("projects");
            let mut picker = app
                .dialog()
                .file()
                .set_title("Import a Claude Code session")
                .add_filter("Claude session", &["jsonl"]);
            if projects.is_dir() {
                picker = picker.set_directory(&projects);
            }
            let picked = picker.blocking_pick_file().and_then(|p| p.into_path().ok());
            match picked {
                Some(path) => nyx_code::claude_import::import_session(&path, &dir).map(Some),
                None => Ok(None),
            }
        })
        .await?
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err("Picking a Claude session file needs the desktop app.".into())
    }
}

/// Code tab: the agent window shows this session. It takes the open
/// project's folder unless it has one already; the answer is its folder.
/// A session with no saved turns yet started here, so it has a lead.
#[tauri::command]
pub(crate) fn code_session_bind(state: State<'_, ShellState>, conversation_id: String) -> String {
    lead::shown(&state.config_dir, &conversation_id);
    state
        .code_sessions
        .bind(&conversation_id, &workspace(&state))
        .to_string_lossy()
        .into_owned()
}

/// Code tab: whether the session started in the agent window, so it has a
/// lead and its plan can be edited there.
#[tauri::command]
pub(crate) fn code_session_lead(state: State<'_, ShellState>, conversation_id: String) -> bool {
    lead::is_lead(&state.config_dir, &conversation_id)
}

/// Code tab: the session's saved plan, as last shown or as the person
/// edited it. `None` for a session with no plan.
#[tauri::command]
pub(crate) fn code_session_plan(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Option<String> {
    lead::read_plan(&state.config_dir, &conversation_id)
}

/// Code tab: where this session left off, or nothing when it has no checkpoint.
#[tauri::command]
pub(crate) fn code_session_left(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Option<code_keep::LeftOff> {
    code_keep::read(&state.config_dir, &conversation_id)
}

/// Code tab: the message Resume sends, from the saved checkpoint.
#[tauri::command]
pub(crate) fn code_session_resume(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<String, String> {
    code_resume_noted(&state.config_dir, &conversation_id)
}

/// The Code tab's resume prompt for `conversation_id`, noted with the chat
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

/// Code tab: the workspace's repo, read only.
#[tauri::command]
pub(crate) async fn code_repo(state: State<'_, ShellState>) -> Result<code::Repo, String> {
    let dir = workspace(&state);
    off_main(move || code::repo(&dir)).await
}

/// Code tab: one changed file's diff, read only.
#[tauri::command]
pub(crate) async fn code_diff(
    state: State<'_, ShellState>,
    path: String,
) -> Result<code::Diff, String> {
    let dir = workspace(&state);
    off_main(move || code::diff(&dir, &path)).await?
}

/// Code tab: mark the start of an agent turn, for the "Last turn" diff range.
/// With `conversation_id`, in the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_turn_mark(
    state: State<'_, ShellState>,
    conversation_id: Option<String>,
) -> Result<(), String> {
    let dir = range_dir(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || code_range::mark_turn(&config, &dir)).await?
}

/// Code tab: the files a diff range changed, read only. With
/// `conversation_id`, in the folder that chat works in.
#[tauri::command]
pub(crate) async fn code_range_changes(
    state: State<'_, ShellState>,
    range: code_range::Range,
    conversation_id: Option<String>,
) -> Result<code_range::Changes, String> {
    let dir = range_dir(&state, conversation_id.as_deref())?;
    let config = state.config_dir.clone();
    off_main(move || code_range::changes(&config, &dir, range)).await?
}

/// Code tab: one file's diff in a diff range, read only. With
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
    off_main(move || code_range::diff(&config, &dir, &path, range)).await?
}

const TURN_RUNS: &str = "Wait for the reply to finish, then try again.";
const NO_CHAT_PROJECT: &str = "Attach a project to this chat first.";

/// The Code tab's folder, or the chat's own: a chat that lost its project
/// never falls back to the Code tab's.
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
    off_main(move || code_range::undo(&config, &dir, &path)).await?
}

/// Chat's Changes sheet: keep one file as it is, so it leaves the list.
#[tauri::command]
pub(crate) async fn code_range_keep(
    state: State<'_, ShellState>,
    path: String,
    conversation_id: String,
) -> Result<(), String> {
    let (config, dir) = chat_project(&state, &conversation_id)?;
    off_main(move || code_range::keep(&config, &dir, &path)).await?
}

/// The config folder and the folder of the project attached to the chat.
fn chat_project(state: &ShellState, conversation_id: &str) -> Result<(PathBuf, PathBuf), String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(TURN_RUNS.into());
    }
    let dir = projects::chat::folder(&state.config_dir, conversation_id).ok_or(NO_CHAT_PROJECT)?;
    Ok((state.config_dir.clone(), dir))
}

/// Code tab: the app's built-in skills, read only.
#[tauri::command]
pub(crate) async fn code_builtins(
    state: State<'_, ShellState>,
) -> Result<Vec<code::Builtin>, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    let home = nyx_core::user_home();
    off_main(move || code::builtins(&dir, home.as_deref(), &config)).await
}

/// Code tab: the test command to show. With `conversation_id`, for the
/// folder that session works in.
#[tauri::command]
pub(crate) async fn code_test_plan(
    state: State<'_, ShellState>,
    command: Option<String>,
    conversation_id: Option<String>,
) -> Result<code_runs::Plan, String> {
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    off_main(move || code_runs::plan(&config, &dir, command.as_deref())).await?
}

/// Code tab: run the test command, with no confirm. With `conversation_id`,
/// in the folder that session works in. A run in a git repository that
/// leaves the files as it found them is kept as the project's last test run.
#[tauri::command]
pub(crate) async fn code_test_run(
    app: AppHandle,
    state: State<'_, ShellState>,
    command: String,
    conversation_id: Option<String>,
) -> Result<code_runs::RunResult, String> {
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    off_main(move || {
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

/// Code tab: stop the test run or deploy in progress, and everything it
/// started. False when nothing was running. Desktop only.
#[tauri::command]
pub(crate) async fn code_run_stop() -> Result<bool, String> {
    off_main(code_runs::stop).await
}

/// Code tab: what a push or "Open PR into" would run, or why it won't.
/// With `conversation_id`, the agent window's Tasks panel: the push of the
/// commit made there, in the session's folder, after every check of the
/// push.
#[tauri::command]
pub(crate) async fn code_ship_plan(
    state: State<'_, ShellState>,
    action: code_ship::Action,
    conversation_id: Option<String>,
) -> Result<code_ship::Plan, String> {
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || match conversation_id {
        Some(id) => ship_gate::push_plan(&config, &dir, &id, &cfg, action),
        None => code_ship::plan(&config, &dir, &cfg, action),
    })
    .await
}

/// Code tab: push the current branch or open its PR, through the push guard,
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
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || match conversation_id {
        Some(id) => ship_gate::push(&config, &dir, &id, &cfg, action, command.as_deref()),
        None => code_ship::ship(&config, &dir, &cfg, action, command.as_deref()),
    })
    .await?
}

/// Code tab: make and check out a branch the guard counts as the app's own.
/// With `conversation_id`, in that session's folder.
#[tauri::command]
pub(crate) async fn code_new_branch(
    state: State<'_, ShellState>,
    name: String,
    conversation_id: Option<String>,
) -> Result<String, String> {
    let dir = workspace_of(&state, conversation_id.as_deref());
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || code_ship::new_branch(&config, &dir, &cfg, &name)).await?
}

/// Code tab: this project's newest pushes, PRs, branches and blocked attempts.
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

/// Settings → Code → Secrets: this project's secret names (never the values).
#[tauri::command]
pub(crate) async fn code_secret_list(
    state: State<'_, ShellState>,
) -> Result<code_secrets::SecretList, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || code_secrets::list_for(&config, &dir)).await
}

/// Settings → Code → Secrets: add a secret or replace its value. The value goes
/// to the OS keychain; only the name is written to disk.
#[tauri::command]
pub(crate) async fn code_secret_set(
    state: State<'_, ShellState>,
    name: String,
    value: String,
) -> Result<code_secrets::SecretList, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    let keep = current(&state).code_ship.activity_keep;
    off_main(move || code_secrets::set_for(&config, &dir, &name, &value, keep)).await?
}

/// Settings → Code → Secrets: delete one secret. Refused unless `confirmed`.
#[tauri::command]
pub(crate) async fn code_secret_delete(
    state: State<'_, ShellState>,
    name: String,
    confirmed: bool,
) -> Result<code_secrets::SecretList, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    let keep = current(&state).code_ship.activity_keep;
    off_main(move || code_secrets::delete_for(&config, &dir, &name, confirmed, keep)).await?
}

/// Code tab and Settings → Code: this project's deploy command, or why it won't run.
#[tauri::command]
pub(crate) async fn code_deploy_plan(
    state: State<'_, ShellState>,
) -> Result<code_deploy::Plan, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || code_deploy::plan(&config, &dir)).await
}

/// Settings → Code: this project's deploy switch and command.
#[tauri::command]
pub(crate) async fn code_deploy_save(
    state: State<'_, ShellState>,
    deploy_enabled: bool,
    command: String,
) -> Result<code_deploy::Settings, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || {
        code_deploy::save_settings_of(
            &config,
            &dir,
            code_deploy::Settings {
                deploy_enabled,
                command,
            },
        )
    })
    .await?
}

/// Code tab: run the deploy, with no confirm. `command` is the text the
/// person was shown; a deploy command changed since then does not run.
#[tauri::command]
pub(crate) async fn code_deploy_run(
    app: AppHandle,
    state: State<'_, ShellState>,
    command: String,
) -> Result<code_runs::RunResult, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    let ship = current(&state).code_ship;
    off_main(move || {
        let result = code_deploy::run(&config, &dir, &ship, &command, |chunk| {
            let _ = app.emit(
                code_deploy::RUN_EVENT,
                code_runs::RunChunk {
                    text: chunk.to_string(),
                    done: false,
                    exit: None,
                    cut: false,
                },
            );
        });
        if let Ok(done) = &result {
            let _ = app.emit(
                code_deploy::RUN_EVENT,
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
/// Code tab editor: one folder of the project, paged by `offset` and `limit`.
#[tauri::command]
pub(crate) async fn code_files_list(
    state: State<'_, ShellState>,
    path: String,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<code_files::Listing, String> {
    let dir = workspace(&state);
    off_main(move || {
        let page_size = limit
            .unwrap_or(code_files::PAGE_DEFAULT)
            .clamp(1, code_files::LIST_MAX);
        code_files::list_page(&dir, &path, offset.unwrap_or(0), page_size)
    })
    .await?
}

/// Code tab quick open: the project's files, without installed packages,
/// build output or gitignored paths, cut at `code_files::WALK_MAX`.
#[tauri::command]
pub(crate) async fn code_files_walk(
    state: State<'_, ShellState>,
) -> Result<code_files::FileWalk, String> {
    let dir = workspace(&state);
    off_main(move || code_files::walk(&dir, code_files::WALK_MAX)).await?
}

/// Code tab editor: open a text file of the project.
#[tauri::command]
pub(crate) async fn code_file_read(
    state: State<'_, ShellState>,
    path: String,
) -> Result<code_files::FileText, String> {
    let dir = workspace(&state);
    off_main(move || code_files::read(&dir, &path)).await?
}

/// Code tab editor: save a text file of the project. The save is logged.
/// `root` is the project folder `code_file_read` returned with the file; the
/// save is refused when the project folder is a different one now. `base`
/// is the file's text the edits were made to; when given, the save is
/// refused if the file no longer holds it.
#[tauri::command]
pub(crate) async fn code_file_write(
    state: State<'_, ShellState>,
    path: String,
    text: String,
    root: String,
    base: Option<String>,
) -> Result<code_files::FileText, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    let keep = current(&state).code_ship.activity_keep;
    off_main(move || {
        code_files::write_logged(&config, &dir, &path, &text, &root, base.as_deref(), keep)
    })
    .await?
}

/// Code tab terminal: open the user's shell in the project folder.
#[tauri::command]
pub(crate) async fn code_term_open(
    app: AppHandle,
    state: State<'_, ShellState>,
    rows: u16,
    cols: u16,
) -> Result<u32, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (&app, &state, rows, cols);
        Err(code_term::NONE.to_string())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let dir = workspace(&state);
        let config = state.config_dir.clone();
        let keep = current(&state).code_ship.activity_keep;
        off_main(move || {
            let held = code_secrets::held_for(&config, &dir);
            let id = code_term::open(code_term::global(), &dir, held, rows, cols, move |chunk| {
                let _ = app.emit(code_term::EVENT, chunk);
            })?;
            // The shell is already printing and the window needs the id to
            // show it, so the id goes back first and the log is written after.
            std::thread::spawn(move || {
                code_term::log(
                    &config,
                    &dir,
                    "Opened a terminal in the project folder.",
                    keep,
                );
            });
            Ok(id)
        })
        .await?
    }
}

/// Code tab terminal: send typed text to the shell.
#[tauri::command]
pub(crate) fn code_term_write(id: u32, data: String) -> Result<(), String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (id, data);
        Err(code_term::NONE.to_string())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    code_term::write(code_term::global(), id, &data)
}

/// Code tab terminal: the window changed size.
#[tauri::command]
pub(crate) fn code_term_resize(id: u32, rows: u16, cols: u16) -> Result<(), String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (id, rows, cols);
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    code_term::resize(code_term::global(), id, rows, cols)
}

/// Code tab terminal: end the shell (the tab closing or the Close button).
#[tauri::command]
pub(crate) async fn code_term_close(state: State<'_, ShellState>) -> Result<(), String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = &state;
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let dir = workspace(&state);
        let config = state.config_dir.clone();
        let keep = current(&state).code_ship.activity_keep;
        off_main(move || {
            if code_term::close(code_term::global()) {
                code_term::log(&config, &dir, "Closed the terminal.", keep);
            }
        })
        .await
    }
}

/// Settings → Code → Pushes and PRs.
#[tauri::command]
pub(crate) fn get_code_ship(state: State<'_, ShellState>) -> code_ship::CodeShip {
    current(&state).code_ship
}

#[tauri::command]
pub(crate) fn save_code_ship(
    state: State<'_, ShellState>,
    ship: code_ship::CodeShip,
) -> Result<code_ship::CodeShip, String> {
    let ship = code_ship::checked(ship)?;
    let next = ShellSettings {
        code_ship: ship.clone(),
        ..current(&state)
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(ship)
}

/// Settings → Code → vstack skills: active version/commit, last sync time,
/// and manual Sync now trigger.
#[tauri::command]
pub(crate) fn vstack_sync_status(
    state: State<'_, ShellState>,
) -> nyx_core::vstack_sync::VstackStatus {
    vstack_sync::status(&state.config_dir)
}

#[tauri::command]
pub(crate) async fn vstack_sync_now(
    state: State<'_, ShellState>,
) -> Result<nyx_core::vstack_sync::VstackStatus, String> {
    let dir = state.config_dir.clone();
    off_main(move || vstack_sync::sync_now(&dir)).await?
}
