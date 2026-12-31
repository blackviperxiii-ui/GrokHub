//! Saves `/bg` and `/send` runs, resumes them after a restart, and posts
//! their results into the chat that started them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nyx_agent::web_origin::RunOrigin;
use nyx_agent::{BackgroundSave, CancelToken, ModelClient};
use nyx_core::bg_runs::{Delivery, NewRun, Status, Step, Store, StoredRun};
use nyx_core::{bg_task_prompt, BgEnd, BG_TASK_MAX};
use serde::Serialize;
use tauri::{Emitter, Manager};

use super::{end_run, runs, Phase, Run};

pub(super) type ClientRef = Arc<dyn ModelClient + Send + Sync>;

#[derive(Clone)]
pub(super) struct Saved {
    pub store: Arc<Store>,
    pub id: u64,
    pub config: PathBuf,
}

static STORES: Mutex<Option<HashMap<PathBuf, Arc<Store>>>> = Mutex::new(None);
static ACTIVE: Mutex<Option<PathBuf>> = Mutex::new(None);
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static DELIVERY: Mutex<()> = Mutex::new(());
static WAITING: Mutex<Option<HashSet<(PathBuf, String)>>> = Mutex::new(None);
static EXITING: AtomicBool = AtomicBool::new(false);

/// Why a queued run was paused, in the words the Agent Inbox shows.
const MODEL_UNREACHABLE: &str =
    "Paused — the AI model isn't reachable right now. Resume when it's back.";

fn log(error: &str) {
    eprintln!("{error}");
}

pub(super) fn store(config: &Path) -> Result<Arc<Store>, String> {
    let mut stores = STORES.lock().unwrap_or_else(|e| e.into_inner());
    let stores = stores.get_or_insert_with(HashMap::new);
    if let Some(store) = stores.get(config) {
        return Ok(store.clone());
    }
    let store = Arc::new(Store::open(config)?);
    stores.insert(config.to_path_buf(), store.clone());
    Ok(store)
}

fn existing(config: &Path) -> Result<Option<Arc<Store>>, String> {
    if !Store::path(config).is_file() {
        return Ok(None);
    }
    store(config).map(Some)
}

fn set_active(config: &Path) {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(config.to_path_buf());
}

pub(super) fn active() -> Option<PathBuf> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
pub(super) fn clear_for_test() {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(super) fn local_id(all: &[Run]) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let max = all.iter().map(|r| r.id).max().unwrap_or(0);
    let mut current = NEXT.load(Ordering::SeqCst);
    loop {
        let id = current.max(max + 1);
        match NEXT.compare_exchange(current, id + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return id,
            Err(actual) => current = actual,
        }
    }
}

fn has_room(all: &[Run]) -> bool {
    let live = all
        .iter()
        .filter(|r| matches!(r.phase, Phase::Running))
        .count();
    live + crate::run_resume::live_count() < BG_TASK_MAX
}

#[allow(clippy::too_many_arguments)]
pub(super) fn start(
    config_dir: PathBuf,
    client: ClientRef,
    model: String,
    workspace: PathBuf,
    task: &str,
    scratch: bool,
    origin: RunOrigin,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    let task = task.trim();
    if task.is_empty() {
        return Err("Nothing to run".into());
    }
    let conversation_id = conversation_id
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    let browser = origin == RunOrigin::Browser;
    let mut all = runs();
    let store = store(&config_dir)?;
    if let Some(chat) = &conversation_id {
        if let Some(existing) = store.list()?.into_iter().find(|r| {
            r.conversation_id.as_ref() == Some(chat)
                && r.task == task
                && r.workspace == workspace
                && r.browser == browser
                && !r.stop_requested
                && (r.status.active() || r.status == Status::Paused)
        }) {
            return Ok(existing.title);
        }
    }
    if !has_room(&all) {
        return Err(format!(
            "{BG_TASK_MAX} background tasks are already running. Stop one first."
        ));
    }
    {
        let _config = nyx_agent::perm::ConfigGuard::set(&config_dir);
        if let Some(chat) = &conversation_id {
            nyx_agent::ensure_background_chat(
                chat,
                &workspace.display().to_string(),
                &model,
                &nyx_core::bg_task_title(task),
            )?;
        }
    }
    let (run, created) = store.create(
        NewRun {
            idempotency_key: None,
            conversation_id,
            task: task.to_string(),
            model,
            workspace,
            scratch,
            browser,
        },
        |scratch, id, key| nyx_agent::scratch::shell_id(scratch, &format!("bg-{id}-{key}")),
    )?;
    let title = run.title.clone();
    if created {
        set_active(&config_dir);
        let saved = Saved {
            store,
            id: run.id,
            config: config_dir,
        };
        launch(&mut all, saved, run, client, LaunchPrompt::Fresh);
    }
    Ok(title)
}

#[derive(Clone, Copy)]
enum LaunchPrompt {
    Fresh,
    Resume,
    Retry,
}

fn launch(
    all: &mut Vec<Run>,
    saved: Saved,
    run: StoredRun,
    client: ClientRef,
    prompt: LaunchPrompt,
) {
    let id = local_id(all);
    let cancel = CancelToken::new();
    all.push(Run {
        id,
        title: run.title.clone(),
        cancel: cancel.clone(),
        stop_asked: false,
        phase: Phase::Running,
        ended_seq: 0,
        saved: Some(saved.clone()),
    });
    let spawned = std::thread::Builder::new()
        .name("background-run".into())
        .spawn(move || {
            let _config = nyx_agent::perm::ConfigGuard::set(&saved.config);
            let checkpoint = {
                let saved = saved.clone();
                nyx_agent::bind_background_checkpoint(&run.session_id, move |event| {
                    checkpoint(&saved, event)
                })
            };
            let prompt = match prompt {
                LaunchPrompt::Fresh => bg_task_prompt(&run.task),
                LaunchPrompt::Resume => run.resume_prompt(),
                LaunchPrompt::Retry => run.retry_prompt(),
            };
            let origin = if run.browser {
                RunOrigin::Browser
            } else {
                RunOrigin::Window
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::unattended::run(crate::unattended::Job {
                    client,
                    model: run.model.clone(),
                    workspace: run.workspace.clone(),
                    session_id: run.session_id.clone(),
                    prompt,
                    // Saved findings must not change which tools the task may use.
                    tools_from: Some(bg_task_prompt(&run.task)),
                    gate: crate::unattended::RunGate::BACKGROUND.with_origin(origin),
                    cancel,
                    resume: false,
                })
            }));
            let (end, text) = match result {
                Ok(done) => {
                    let end = if done.stop_reason == "halted" {
                        BgEnd::Stopped
                    } else if !done.error.is_empty() {
                        BgEnd::Failed(done.error.clone())
                    } else {
                        BgEnd::Done
                    };
                    (end, done.text)
                }
                Err(_) => (
                    BgEnd::Failed("The background task stopped unexpectedly.".into()),
                    String::new(),
                ),
            };
            drop(checkpoint);
            finish_run(id, &saved, end, &text);
        });
    if let Err(error) = spawned {
        let message = format!("Could not start the background task: {error}");
        let end = BgEnd::Failed(message);
        if let Some(saved) = all
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.saved.as_ref())
        {
            if let Err(e) = saved.store.finish(saved.id, &end, "") {
                log(&e);
            }
        }
        let body = nyx_core::bg_result_body(&end, "");
        end_run(all, id, end, body);
    }
}

fn finish_run(id: u64, saved: &Saved, end: BgEnd, text: &str) {
    {
        let mut all = runs();
        let asked = all
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|r| r.stop_asked);
        // Quitting interrupts the run; the next start resumes it.
        if EXITING.load(Ordering::SeqCst) && !asked && end != BgEnd::Done {
            end_run(&mut all, id, BgEnd::Stopped, String::new());
            return;
        }
        let end = if asked { BgEnd::Stopped } else { end };
        let (end, body) = match saved.store.finish(saved.id, &end, text) {
            Ok(stored) => {
                let end = match stored.status {
                    Status::Done => BgEnd::Done,
                    Status::Failed => BgEnd::Failed(stored.result.clone()),
                    Status::Stopped => BgEnd::Stopped,
                    Status::Queued | Status::Running | Status::Paused => end,
                };
                (end, stored.result)
            }
            Err(e) => {
                log(&e);
                let body = nyx_core::bg_result_body(&end, text);
                (end, body)
            }
        };
        end_run(&mut all, id, end, body);
    }
    deliver_pending(&saved.config, None);
    if !EXITING.load(Ordering::SeqCst) {
        pump(&saved.config);
    }
}

/// Saves each step before the engine runs it, and each tool's output as soon
/// as the tool ends. The engine calls this for every model transport.
fn checkpoint(saved: &Saved, event: nyx_agent::BackgroundCheckpoint<'_>) -> Result<(), String> {
    let store = &saved.store;
    let id = saved.id;
    match event {
        nyx_agent::BackgroundCheckpoint::Output { call_id, output } => {
            let before = store.get(id)?;
            if !before
                .checkpoint
                .inflight
                .iter()
                .any(|s| s.call_id == call_id)
            {
                return Ok(());
            }
            store
                .update(id, |run| {
                    if let Some(at) = run
                        .checkpoint
                        .inflight
                        .iter()
                        .position(|s| s.call_id == call_id)
                    {
                        let step = run.checkpoint.inflight.remove(at);
                        run.checkpoint.push(&format!("{}: {output}", step.name));
                    }
                    Ok(())
                })
                .map(|_| ())
        }
        nyx_agent::BackgroundCheckpoint::Step { text, calls } => store
            .update(id, |run| {
                if !run.status.active() {
                    return Ok(());
                }
                run.checkpoint.turns += 1;
                if !calls.is_empty() {
                    run.checkpoint.push(text);
                }
                for call in calls {
                    // A read-only session refuses every tool that changes something.
                    let side_effect =
                        !run.readonly && !nyx_agent::background_step_is_readonly(&call.name);
                    run.checkpoint.inflight.push(Step {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        side_effect,
                    });
                }
                Ok(())
            })
            .map(|_| ()),
    }
}

fn app_client(config: &Path) -> Result<ClientRef, String> {
    let Some(app) = APP.get() else {
        return Err("The desktop app is not ready.".into());
    };
    let state = app.state::<crate::ShellState>();
    if state.config_dir != config {
        return Err("This background task belongs to another configuration.".into());
    }
    let settings = crate::current(&state);
    crate::route(&settings, crate::agent::SessionMode::Chat, config).map(|r| r.client)
}

/// Starts queued runs while there is room.
pub(super) fn pump(config: &Path) {
    let Ok(Some(store)) = existing(config) else {
        return;
    };
    let queued = store
        .list()
        .map(|all| all.iter().any(|r| r.status == Status::Queued))
        .unwrap_or(false);
    if !queued {
        return;
    }
    {
        let all = runs();
        if !has_room(&all) {
            return;
        }
    }
    let client = resume_client(config);
    pump_with(config, client);
}

#[cfg(test)]
pub(super) static TEST_CLIENT: Mutex<Option<(PathBuf, ClientRef)>> = Mutex::new(None);

fn resume_client(config: &Path) -> Result<ClientRef, String> {
    #[cfg(test)]
    if let Some((dir, client)) = TEST_CLIENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        if dir == config {
            return Ok(client.clone());
        }
    }
    app_client(config)
}

fn can_resume(_config: &Path) -> bool {
    #[cfg(test)]
    if TEST_CLIENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(dir, _)| dir == _config)
    {
        return true;
    }
    APP.get().is_some()
}

/// Another kind of background worker freed a slot. Start queued runs on a
/// separate thread, since the caller may still hold locks.
pub(crate) fn capacity_released(config: PathBuf) {
    if EXITING.load(Ordering::SeqCst) || !can_resume(&config) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("background-queue".into())
        .spawn(move || {
            let _config = nyx_agent::perm::ConfigGuard::set(&config);
            if !EXITING.load(Ordering::SeqCst) {
                pump(&config);
            }
        });
    if let Err(e) = spawned {
        log(&format!("Could not start queued background tasks: {e}"));
    }
}

pub(super) fn pump_with(config: &Path, client: Result<ClientRef, String>) {
    let Ok(Some(store)) = existing(config) else {
        return;
    };
    let mut all = runs();
    let list = match store.list() {
        Ok(list) => list,
        Err(e) => {
            log(&e);
            return;
        }
    };
    for run in list.into_iter().filter(|r| r.status == Status::Queued) {
        if !has_room(&all) {
            break;
        }
        match &client {
            Ok(client) => {
                let started = store.update(run.id, |r| {
                    if r.status != Status::Queued {
                        return Err("This background task is no longer queued.".into());
                    }
                    let retry = r.from_retry;
                    r.from_retry = false;
                    r.status = Status::Running;
                    r.result.clear();
                    Ok(retry)
                });
                match started {
                    Ok((run, retry)) => {
                        let saved = Saved {
                            store: store.clone(),
                            id: run.id,
                            config: config.to_path_buf(),
                        };
                        let prompt = if retry {
                            LaunchPrompt::Retry
                        } else {
                            LaunchPrompt::Resume
                        };
                        launch(&mut all, saved, run, client.clone(), prompt);
                    }
                    Err(e) => log(&e),
                }
            }
            Err(e) => {
                log(&format!(
                    "Paused background task {} because the model is unavailable: {e}",
                    run.id
                ));
                if let Err(e) = store.update(run.id, |r| {
                    r.status = Status::Paused;
                    r.result = MODEL_UNREACHABLE.into();
                    Ok(())
                }) {
                    log(&e);
                }
            }
        }
    }
}

/// Called when the desktop app starts, before the window can start new runs.
pub(crate) fn setup(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
    let config = app.state::<crate::ShellState>().config_dir.clone();
    set_active(&config);
    match existing(&config) {
        Ok(Some(store)) => {
            if let Err(e) = store.recover() {
                log(&e);
                return;
            }
        }
        Ok(None) => return,
        Err(e) => {
            log(&e);
            return;
        }
    }
    std::thread::spawn(move || {
        let _config = nyx_agent::perm::ConfigGuard::set(&config);
        deliver_pending(&config, None);
        pump(&config);
    });
}

pub(crate) fn exiting() {
    EXITING.store(true, Ordering::SeqCst);
}

/// Records that the user stopped a saved run.
pub(super) fn mark_stopped(saved: &Saved) {
    if let Err(e) = saved.store.update(saved.id, |r| {
        if r.status.active() {
            r.stop_requested = true;
        }
        Ok(())
    }) {
        log(&e);
    }
}

/// Stops saved runs that are queued or paused and have no worker.
pub(super) fn stop_waiting() -> usize {
    let Some(config) = active() else {
        return 0;
    };
    let Ok(Some(store)) = existing(&config) else {
        return 0;
    };
    let Ok(list) = store.list() else {
        return 0;
    };
    let mut stopped = 0;
    for run in list
        .into_iter()
        .filter(|r| matches!(r.status, Status::Queued | Status::Paused))
    {
        if stop_saved(&store, run.id).is_ok() {
            stopped += 1;
        }
    }
    stopped
}

fn stop_saved(store: &Store, id: u64) -> Result<(), String> {
    store
        .update(id, |r| {
            match r.status {
                Status::Queued | Status::Paused => {
                    r.status = Status::Stopped;
                    r.stop_requested = true;
                    r.result.clear();
                    r.checkpoint.inflight.clear();
                }
                Status::Running => r.stop_requested = true,
                Status::Done | Status::Failed | Status::Stopped => {
                    return Err("This background task has already ended.".into());
                }
            }
            Ok(())
        })
        .map(|_| ())
}

/// The lines a bare `/bg` shows for saved runs.
pub(super) fn saved_runs(config: &Path) -> Vec<StoredRun> {
    match existing(config) {
        Ok(Some(store)) => store.list().unwrap_or_else(|e| {
            log(&e);
            Vec::new()
        }),
        Ok(None) => Vec::new(),
        Err(e) => {
            log(&e);
            Vec::new()
        }
    }
}

fn wait_for(config: &Path, chat: &str, waiting: bool) {
    let mut all = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(HashSet::new);
    let key = (config.to_path_buf(), chat.to_string());
    if waiting {
        all.insert(key);
    } else {
        all.remove(&key);
    }
}

/// Posts every finished result that has not reached its chat. A chat in the
/// middle of a turn gets it when that turn ends.
pub(super) fn deliver_pending(config: &Path, only_chat: Option<&str>) {
    let Ok(Some(store)) = existing(config) else {
        return;
    };
    let _delivery = DELIVERY.lock().unwrap_or_else(|e| e.into_inner());
    let _config = nyx_agent::perm::ConfigGuard::set(config);
    let list = match store.list() {
        Ok(list) => list,
        Err(e) => {
            log(&e);
            return;
        }
    };
    for run in list {
        if run.delivery != Delivery::Pending {
            continue;
        }
        let Some(chat) = run.conversation_id.clone() else {
            continue;
        };
        if only_chat.is_some_and(|only| only != chat) {
            continue;
        }
        let text = run.chat_message();
        // Register first: the turn may end right after the check below.
        wait_for(config, &chat, true);
        let delivery =
            match crate::agent::save_background_result(&chat, &run.idempotency_key, &text) {
                Ok(None) => continue,
                Ok(Some(BackgroundSave::Saved)) => {
                    if let Some(app) = APP.get() {
                        if app.state::<crate::ShellState>().config_dir == config {
                            let _ = app.emit(
                                crate::CHAT_EVENT,
                                serde_json::json!({
                                    "conversationId": chat,
                                    "event": crate::agent::UiEvent::Report { text },
                                    "helper": true,
                                }),
                            );
                        }
                    }
                    Delivery::Delivered
                }
                Ok(Some(BackgroundSave::AlreadySaved)) => Delivery::Delivered,
                Ok(Some(BackgroundSave::ChatDeleted)) => Delivery::ChatDeleted,
                Err(e) => {
                    log(&e);
                    continue;
                }
            };
        let deleted = delivery == Delivery::ChatDeleted;
        if let Err(e) = store.update(run.id, |r| {
            r.delivery = delivery;
            if deleted {
                r.conversation_id = None;
            }
            Ok(())
        }) {
            log(&e);
        }
    }
}

/// A chat's turn ended: post the results that waited for it.
pub(crate) fn turn_ended(chat: &str) {
    let configs: Vec<PathBuf> = {
        let all = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        all.as_ref()
            .map(|all| {
                all.iter()
                    .filter(|(_, c)| c == chat)
                    .map(|(config, _)| config.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    for config in configs {
        deliver_pending(&config, Some(chat));
        let still = existing(&config)
            .ok()
            .flatten()
            .and_then(|s| s.list().ok())
            .is_some_and(|list| {
                list.iter().any(|r| {
                    r.delivery == Delivery::Pending && r.conversation_id.as_deref() == Some(chat)
                })
            });
        if !still {
            wait_for(&config, chat, false);
        }
    }
}

pub(crate) fn forget_chats(config: &Path, chats: &[String]) {
    match existing(config) {
        Ok(Some(store)) => {
            for chat in chats {
                if let Err(e) = store.forget_chat(chat) {
                    log(&e);
                }
            }
        }
        Ok(None) => {}
        Err(e) => log(&e),
    }
}

/// One row of the Agent Inbox.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxRun {
    pub id: u64,
    pub title: String,
    pub conversation_id: Option<String>,
    pub status: Status,
    /// `waiting`, `review`, `failed` or `working`.
    pub group: &'static str,
    pub result: String,
    pub progress: Vec<String>,
    pub delivered: bool,
    pub chat_deleted: bool,
    pub reviewed: bool,
    pub resumes: u32,
    pub updated_at: u64,
}

fn group(run: &StoredRun) -> (u8, &'static str) {
    match run.status {
        Status::Paused => (0, "waiting"),
        Status::Done => (1, "review"),
        Status::Failed => (2, "failed"),
        Status::Queued | Status::Running => (3, "working"),
        Status::Stopped => (4, "stopped"),
    }
}

fn to_inbox_run(run: StoredRun) -> InboxRun {
    InboxRun {
        id: run.id,
        group: group(&run).1,
        title: run.title,
        conversation_id: run.conversation_id,
        status: run.status,
        result: run.result,
        progress: run.checkpoint.entries,
        delivered: run.delivery == Delivery::Delivered,
        chat_deleted: run.delivery == Delivery::ChatDeleted,
        reviewed: run.reviewed,
        resumes: run.resumes,
        updated_at: run.updated_at,
    }
}

pub(crate) fn inbox(config: &Path) -> Result<Vec<InboxRun>, String> {
    let Some(store) = existing(config)? else {
        return Ok(Vec::new());
    };
    deliver_pending(config, None);
    let mut list = store.list()?;
    list.sort_by(|a, b| {
        a.reviewed
            .cmp(&b.reviewed)
            .then_with(|| group(a).0.cmp(&group(b).0))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(list.into_iter().map(to_inbox_run).collect())
}

/// Paused and failed unreviewed runs for Home Needs attention. Read-only: does
/// not deliver results or create the store when it is missing.
pub(crate) fn home_attention_runs(config: &Path) -> Vec<InboxRun> {
    let Ok(Some(store)) = existing(config) else {
        return Vec::new();
    };
    let Ok(list) = store.list() else {
        return Vec::new();
    };
    let mut out: Vec<InboxRun> = list
        .into_iter()
        .filter(|r| {
            !r.reviewed && matches!(r.status, Status::Paused | Status::Failed)
        })
        .map(to_inbox_run)
        .collect();
    out.sort_by(|a, b| {
        // Paused (waiting) before failed, then newest first.
        let rank = |s: Status| match s {
            Status::Paused => 0u8,
            Status::Failed => 1,
            _ => 2,
        };
        rank(a.status)
            .cmp(&rank(b.status))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Action {
    Stop,
    Resume,
    Review,
    Remove,
    Retry,
}

pub(crate) fn act(config: &Path, id: u64, action: Action) -> Result<(), String> {
    let store = store(config)?;
    match action {
        Action::Stop => {
            let mut all = runs();
            stop_saved(&store, id)?;
            for run in all.iter_mut() {
                if matches!(run.phase, Phase::Running)
                    && run
                        .saved
                        .as_ref()
                        .is_some_and(|s| s.id == id && s.config == config)
                {
                    run.stop_asked = true;
                    run.cancel.cancel();
                }
            }
            Ok(())
        }
        Action::Resume => {
            {
                let _all = runs();
                store.update(id, |r| {
                    if r.status != Status::Paused {
                        return Err("Only a paused background task can resume.".into());
                    }
                    r.status = Status::Queued;
                    r.resumes = 0;
                    r.stop_requested = false;
                    r.checkpoint.inflight.clear();
                    r.result.clear();
                    Ok(())
                })?;
            }
            pump(config);
            Ok(())
        }
        Action::Review => store
            .update(id, |r| {
                // Finished tasks and paused ones (waiting on you) can be cleared
                // from Needs attention / the inbox without removing the row.
                if r.status.active() {
                    return Err("This background task is still running.".into());
                }
                r.reviewed = true;
                Ok(())
            })
            .map(|_| ()),
        Action::Remove => {
            let _delivery = DELIVERY.lock().unwrap_or_else(|e| e.into_inner());
            let mut all = runs();
            store.remove(id)?;
            all.retain(|r| {
                !r.saved
                    .as_ref()
                    .is_some_and(|s| s.id == id && s.config == config)
            });
            Ok(())
        }
        Action::Retry => retry(config, &store, id),
    }
}

/// Re-queues a failed or stopped task in the same chat, marks the old row
/// reviewed, and keeps any saved progress as context for the new run.
fn retry(config: &Path, store: &Arc<Store>, id: u64) -> Result<(), String> {
    let old = store.get(id)?;
    if !matches!(old.status, Status::Failed | Status::Stopped) {
        return Err("Only a failed or stopped background task can try again.".into());
    }
    let progress = old.checkpoint.entries.clone();
    let mut conversation_id = old.conversation_id.clone();
    let mut chat_deleted = old.delivery == Delivery::ChatDeleted;
    if let Some(chat) = conversation_id.clone() {
        let _config = nyx_agent::perm::ConfigGuard::set(config);
        match nyx_agent::ensure_background_chat(
            &chat,
            &old.workspace.display().to_string(),
            &old.model,
            &old.title,
        ) {
            Ok(()) => {}
            Err(e) if e.contains("deleted") => {
                chat_deleted = true;
                conversation_id = None;
            }
            Err(e) => return Err(e),
        }
    } else if old.delivery == Delivery::ChatDeleted {
        chat_deleted = true;
    }

    store.update(id, |r| {
        r.reviewed = true;
        Ok(())
    })?;

    let (created_run, created) = store.create(
        NewRun {
            idempotency_key: None,
            conversation_id: conversation_id.clone(),
            task: old.task.clone(),
            model: old.model.clone(),
            workspace: old.workspace.clone(),
            scratch: old.scratch,
            browser: old.browser,
        },
        |scratch, id, key| nyx_agent::scratch::shell_id(scratch, &format!("bg-{id}-{key}")),
    )?;
    if !created {
        // An active copy of this task is already in the inbox.
        return Ok(());
    }

    store.update(created_run.id, |r| {
        r.status = Status::Queued;
        r.checkpoint.entries = progress;
        r.from_retry = true;
        if chat_deleted {
            r.conversation_id = None;
            r.delivery = Delivery::ChatDeleted;
        }
        Ok(())
    })?;
    set_active(config);
    pump(config);
    Ok(())
}

#[tauri::command]
pub(crate) async fn agent_inbox(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<Vec<InboxRun>, String> {
    let config = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || inbox(&config))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn agent_inbox_action(
    state: tauri::State<'_, crate::ShellState>,
    id: u64,
    action: Action,
) -> Result<Vec<InboxRun>, String> {
    let config = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        act(&config, id, action)?;
        inbox(&config)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The inbox as a paired browser sees it: only runs of chats it owns.
pub(crate) fn remote_inbox(
    config: &Path,
    owns: impl Fn(&str) -> bool,
) -> Result<Vec<InboxRun>, String> {
    Ok(inbox(config)?
        .into_iter()
        .filter(|r| r.conversation_id.as_deref().is_some_and(&owns))
        .collect())
}

pub(crate) fn remote_action(
    config: &Path,
    id: u64,
    action: Action,
    owns: impl Fn(&str) -> bool,
) -> Result<Vec<InboxRun>, String> {
    let allowed = existing(config)?
        .map(|s| s.get(id))
        .transpose()?
        .and_then(|r| r.conversation_id)
        .is_some_and(|chat| owns(&chat));
    if !allowed {
        return Err("That background task is not available.".into());
    }
    act(config, id, action)?;
    remote_inbox(config, owns)
}
