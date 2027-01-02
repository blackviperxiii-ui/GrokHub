//! Workboard and Sessions Board IPC commands and background runners.

use std::path::Path;
#[cfg(desktop)]
use std::time::Duration;

use tauri::State;
#[cfg(desktop)]
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    agent, automations, bg_runs, card_chat, current, helper_asks, history, inbox, now_clock,
    off_main, playbooks, route, run_gate, run_resume, sessions_board, turns, unattended, web_chats,
    workboard, ShellSettings, ShellState,
};
#[cfg(desktop)]
use crate::{chat_client, chat_turn, os_extras, settings, Turn};

/// The board file's mtime; the page reloads only when it changes.
#[tauri::command]
pub(crate) async fn workboard_stamp(state: State<'_, ShellState>) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::stamp(&dir)).await
}

/// A card's progress log tail, read when its drawer opens.
#[tauri::command]
pub(crate) async fn workboard_log(
    state: State<'_, ShellState>,
    id: String,
) -> Result<Vec<nyx_core::WorkLogEvent>, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::log_tail(&dir, &id)).await
}

/// Resume a paused or interrupted run from its checkpoint (KB-03). An
/// automation's or a background run's card resumes as an unattended run on
/// that card; any other card sends its resume block once in its chat. A
/// resumed step that may drive the desktop asks the game guard first.
#[tauri::command]
pub(crate) async fn workboard_resume(
    state: State<'_, ShellState>,
    id: String,
    conversation_id: String,
) -> Result<workboard::Resume, String> {
    let settings = current(&state);
    let dir = state.config_dir.clone();
    // The chats the page sends into: the card's, and the open one.
    let busy: std::collections::HashSet<String> = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, s)| s.busy())
        .map(|(id, _)| id.clone())
        .collect();
    let resumed = off_main(move || {
        let card = nyx_core::work_run::read_board_file(&nyx_core::work_run::board_path(&dir))?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| workboard::GONE.to_string())?;
        if nyx_core::work_resume::resume_touches_desktop(&card, settings.desktop_control) {
            if let Some(why) = unattended::game_hold() {
                return Err(why);
            }
        }
        if !run_resume::unattended_card(&card) {
            // The page sends the block into the chat; a busy chat would drop it.
            let into = [
                card.thread_id.as_deref().unwrap_or_default(),
                conversation_id.as_str(),
                settings.last_chat.as_str(),
            ];
            if into.iter().any(|c| busy.contains(*c)) {
                return Err("Wait for the chat to finish its answer first.".into());
            }
            let mode =
                unattended::RunGate::scheduled(settings.approvals.mode(), false, None).wire();
            return workboard::resume(&dir, &id, &conversation_id, mode);
        }
        resume_in_background(&dir, &settings, &id, false)?;
        Ok(workboard::Resume {
            conversation_id: String::new(),
            prompt: String::new(),
            background: true,
            page: workboard::load(&dir)?,
        })
    })
    .await??;
    noted_resume(&state.config_dir, resumed)
}

/// A resume the page sends at once in its chat, noted with the chat as
/// typed by no one: its block is the card's checkpoint and steps, which the
/// model wrote.
pub(crate) fn noted_resume(
    config_dir: &Path,
    resumed: workboard::Resume,
) -> Result<workboard::Resume, String> {
    if !resumed.background {
        turns::note_sent(
            config_dir,
            &resumed.conversation_id,
            &resumed.prompt,
            &nyx_core::Typed::nothing(),
        )?;
    }
    Ok(resumed)
}

/// Start an unattended resume of card `id`: the card goes to Doing now, and
/// the run goes on its own thread.
fn resume_in_background(
    dir: &Path,
    settings: &ShellSettings,
    id: &str,
    auto: bool,
) -> Result<(), String> {
    let route = route(settings, agent::SessionMode::Chat, dir)?;
    let (model, _) = nyx_agent::route::host::chat_start();
    let gate = run_gate(&route);
    let job = run_resume::prepare(
        dir,
        id,
        &model,
        gate,
        auto,
        &nyx_agent::session_intact,
        bg_runs::live_count(),
        nyx_core::now_ms(),
    )?;
    let (dir, client, workspace) = (dir.to_path_buf(), route.client, route.workspace);
    std::thread::spawn(move || {
        run_resume::run(&dir, job, client, &model, workspace);
    });
    Ok(())
}

/// Every five seconds: the agent's own interrupted automation and background
/// cards resume once per interruption, twice a day at most; past that they
/// wait in Blocked and the bell says so. While runs are full, the agent is
/// signed out or a game holds the desktop, a card waits, its try unspent.
#[cfg(desktop)]
pub(crate) fn start_auto_resume(app: AppHandle) {
    use nyx_core::work_resume::AutoResume;
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let state = app.state::<ShellState>();
        let dir = state.config_dir.clone();
        let now = nyx_core::now_ms();
        automations::interrupt_dead_runs(&dir);
        for (card, decision) in run_resume::auto_picks(&dir, now) {
            match decision {
                AutoResume::GiveUp => {
                    if let Some(stopped) = run_resume::give_up(&dir, &card.id, now) {
                        os_extras::auto_resume_stopped(&app, &stopped.text);
                        let _ = app.emit(run_resume::AUTO_RESUME_EVENT, &stopped);
                    }
                }
                AutoResume::Go => {
                    let settings = current(&state);
                    let game = unattended::game_hold();
                    let waits = run_resume::waits(
                        &card,
                        bg_runs::live_count(),
                        settings.desktop_control,
                        game.as_deref(),
                    );
                    if waits || chat_client(&dir).is_err() {
                        continue;
                    }
                    if let Err(why) = resume_in_background(&dir, &settings, &card.id, true) {
                        run_resume::auto_failed(&dir, &card.id, &why, now);
                    }
                }
            }
        }
    });
}

/// Workboard → a card's own chat: Say gives the card its chat (the page's
/// new id when it has none here) and the message, which the page then sends
/// with `send_chat`, so it streams like any chat. Desktop only.
#[tauri::command]
pub(crate) async fn workboard_say(
    state: State<'_, ShellState>,
    id: String,
    text: nyx_core::Typed,
    conversation_id: String,
) -> Result<card_chat::Say, String> {
    let dir = state.config_dir.clone();
    let typed = text.clone();
    let said =
        off_main(move || card_chat::say(&dir, &id, text.as_str(), &conversation_id)).await??;
    noted_say(&state.config_dir, said, &typed)
}

/// A card chat's message, noted with its chat: it holds the card's work
/// prompt and notes, and of it the person typed only `typed`.
pub(crate) fn noted_say(
    config_dir: &Path,
    said: card_chat::Say,
    typed: &nyx_core::Typed,
) -> Result<card_chat::Say, String> {
    turns::note_sent(config_dir, &said.conversation_id, &said.message, typed)?;
    Ok(said)
}

/// The Workboard's queue, while the cabin is closed: once a second, the
/// oldest queued card starts as a turn in its own chat when no chat of yours
/// runs, no other queued card runs, there is room for background runs, no
/// game holds it, Halt doesn't hold it and the agent is ready.
#[cfg(desktop)]
pub(crate) fn start_card_queue(app: AppHandle) {
    std::thread::spawn(move || {
        let config_dir = app.state::<ShellState>().config_dir.clone();
        card_chat::seed(&config_dir);
        let mut queue = card_chat::Queue::default();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let state = app.state::<ShellState>();
            let foreground = state
                .chats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|s| s.busy());
            let now = nyx_core::now_ms();
            let gate = queue_gate(&config_dir, foreground, now);
            let mode = match current(&state).approvals {
                settings::Approvals::Auto => nyx_core::wire::PermissionMode::Auto,
                settings::Approvals::Always => nyx_core::wire::PermissionMode::AlwaysApprove,
            };
            let ready = || chat_client(&config_dir).is_ok();
            let new_chat = || card_chat::new_chat_id(now);
            let look = card_chat::Look {
                now,
                gate,
                ready: &ready,
                new_chat: &new_chat,
                mode,
            };
            let Some(start) = queue.tick(&config_dir, look) else {
                continue;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<ShellState>();
                // A queued card's work prompt: no one typed it.
                let turn = Turn {
                    text: start.message,
                    typed: nyx_core::Typed::nothing(),
                    mode: None,
                    attachments: Vec::new(),
                    clock: None,
                    print_lab_view: None,
                    plan: nyx_agent::PlanRunCtx::nyx(nyx_core::wire::PlanTrigger::Background),
                };
                let settings = current(&state);
                let stop = chat_turn(app.clone(), &state, start.chat.clone(), turn, settings).await;
                if card_chat::running(&start.chat) {
                    card_chat::turn_ended(&state.config_dir, &start.chat, &stop);
                }
            });
        }
    });
}

/// What holds the queue now.
#[cfg(desktop)]
fn queue_gate(config_dir: &Path, foreground: bool, now: u64) -> nyx_core::work_triage::QueueGate {
    nyx_core::work_triage::QueueGate {
        foreground,
        bg_live: bg_runs::live_count() + run_resume::live_count(),
        game: nyx_core::work_chat::queue_game_wait(&nyx_desktop::game_guard::peek()),
        halted: crate::night::halted(config_dir, now),
        ..Default::default()
    }
}

fn busy_chats(state: &ShellState) -> std::collections::HashSet<String> {
    let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    chats
        .iter()
        .filter(|(id, s)| s.busy() || helper_asks::in_turn(id))
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
pub(crate) fn sessions_board_facts(
    state: &ShellState,
    web: bool,
) -> Vec<sessions_board::SessionFact> {
    sessions_board_facts_from(&state.config_dir, web, &busy_chats(state))
}

fn sessions_board_facts_from(
    dir: &Path,
    web: bool,
    busy_ids: &std::collections::HashSet<String>,
) -> Vec<sessions_board::SessionFact> {
    use sessions_board::{RunStatus, SessionFact};
    let mut rows = history::list(dir);
    if web {
        let readable = web_chats::readable(dir);
        rows.retain(|row| readable.sees(&row.id));
    }
    let waiting: std::collections::HashSet<String> = {
        let mut set: std::collections::HashSet<String> = inbox::decisions(dir)
            .into_iter()
            .filter(|d| !d.chat_id.is_empty())
            .map(|d| d.chat_id)
            .collect();
        for row in &rows {
            if helper_asks::needs_you(&row.id) {
                set.insert(row.id.clone());
            }
        }
        set
    };
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
        let busy = busy_ids.contains(&row.id) || helper_asks::in_turn(&row.id);
        let failed = session_recently_failed(dir, &row.id);
        let run = if waiting.contains(&row.id) {
            RunStatus::Waiting
        } else if failed {
            RunStatus::Failed
        } else if busy {
            RunStatus::Running
        } else {
            RunStatus::Idle
        };
        let (preview, prs, involving_me) = session_tile_bits(dir, &row.id);
        facts.push(SessionFact {
            id: row.id,
            title: row.title,
            updated_ms: row.updated,
            preview,
            run,
            prs,
            involving_me,
        });
    }
    facts
}

fn session_recently_failed(config_dir: &Path, id: &str) -> bool {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    match nyx_agent::work_for(id) {
        Ok(works) => works.iter().any(|w| {
            matches!(w.ended, Some(nyx_agent::Ended::Failed(_)))
                && !matches!(
                    w.state,
                    nyx_agent::WorkState::Merged | nyx_agent::WorkState::Discarded
                )
        }),
        Err(_) => false,
    }
}

fn session_tile_bits(config_dir: &Path, id: &str) -> (String, Vec<sessions_board::PrLink>, bool) {
    match history::load(config_dir, id, 40) {
        Ok(t) => {
            let mut involving_me = false;
            let mut blob = String::new();
            for line in &t.lines {
                if matches!(line.role, history::Role::User) {
                    involving_me = true;
                }
                if !blob.is_empty() {
                    blob.push(' ');
                }
                blob.push_str(&line.text);
            }
            let preview = t
                .lines
                .iter()
                .rev()
                .find(|l| !l.text.trim().is_empty())
                .map(|l| l.text.clone())
                .unwrap_or_default();
            (preview, sessions_board::extract_prs(&blob), involving_me)
        }
        Err(_) => (String::new(), Vec::new(), true),
    }
}

/// Sessions board: conversations in columns by rules and pins.
#[tauri::command]
pub(crate) async fn get_sessions_board(
    state: State<'_, ShellState>,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    sessions_board_get(&state, false, filter, query).await
}

/// [`get_sessions_board`], for a paired browser when `web`.
pub(crate) async fn sessions_board_get(
    state: &ShellState,
    web: bool,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let busy = busy_chats(state);
    off_main(move || {
        let facts = sessions_board_facts_from(&dir, web, &busy);
        Ok(sessions_board::page_from(&dir, facts, filter, &query))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn sessions_board_stamp(state: State<'_, ShellState>) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || Ok(sessions_board::stamp(&dir))).await?
}

#[tauri::command]
pub(crate) async fn sessions_board_pin(
    state: State<'_, ShellState>,
    id: String,
    column_id: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    sessions_board_pin_for(&state, false, id, column_id, filter, query).await
}

/// [`sessions_board_pin`], for a paired browser when `web`.
pub(crate) async fn sessions_board_pin_for(
    state: &ShellState,
    web: bool,
    id: String,
    column_id: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let busy = busy_chats(state);
    off_main(move || {
        sessions_board::update(&dir, |spec| sessions_board::set_pin(spec, &id, &column_id))?;
        let facts = sessions_board_facts_from(&dir, web, &busy);
        Ok(sessions_board::page_from(&dir, facts, filter, &query))
    })
    .await?
}

/// Board agent reshape: deterministic column edits (Auto only; no model picker).
#[tauri::command]
pub(crate) async fn sessions_board_reshape(
    state: State<'_, ShellState>,
    instruction: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::ReshapeResult, String> {
    sessions_board_reshape_for(&state, false, instruction, filter, query).await
}

/// [`sessions_board_reshape`], for a paired browser when `web`.
pub(crate) async fn sessions_board_reshape_for(
    state: &ShellState,
    web: bool,
    instruction: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::ReshapeResult, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let busy = busy_chats(state);
    off_main(move || {
        let note =
            sessions_board::update(&dir, |spec| sessions_board::reshape(spec, &instruction))?;
        let facts = sessions_board_facts_from(&dir, web, &busy);
        Ok(sessions_board::ReshapeResult {
            note,
            page: sessions_board::page_from(&dir, facts, filter, &query),
        })
    })
    .await?
}

/// Workboard: the cabin's work cards from the same file, through the shared
/// board lock and merge.
#[tauri::command]
pub(crate) async fn get_workboard(state: State<'_, ShellState>) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::load(&dir)).await?
}

#[tauri::command]
pub(crate) async fn workboard_add(
    state: State<'_, ShellState>,
    title: String,
    detail: String,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::add(&dir, &title, &detail)).await?
}

#[tauri::command]
pub(crate) async fn workboard_act(
    state: State<'_, ShellState>,
    id: String,
    act: workboard::Act,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::act(&dir, &id, act)).await?
}

#[tauri::command]
pub(crate) async fn workboard_work(
    state: State<'_, ShellState>,
    id: String,
    conversation_id: Option<String>,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::work_in(&dir, &id, conversation_id.as_deref())).await?
}

/// Delete every archived card archived `days` ago or more (0: all of them),
/// with their logs. The page asks first with the count.
/// Start a playbook on a card: linked, then started as Work.
#[tauri::command]
pub(crate) async fn workboard_playbook(
    state: State<'_, ShellState>,
    id: String,
    playbook: String,
    name: String,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::start_playbook(&dir, &id, &playbook, &name)).await?
}

/// Home's Playbooks row: start that playbook on a new Workboard card.
#[tauri::command]
pub(crate) async fn home_run_playbook(
    state: State<'_, ShellState>,
    id: String,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let page = playbooks::load(&dir);
        let row = page
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or("That playbook is gone. Open Playbooks to pick another.")?;
        workboard::start_playbook_card(&dir, &row.id, &row.name, &row.summary)
    })
    .await?
}

/// Make it recurring: an automation from the card that then owns it.
#[tauri::command]
pub(crate) async fn workboard_recur(
    state: State<'_, ShellState>,
    id: String,
    choice: usize,
    clock: automations::Clock,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    let by = automations::RunOrigin::Window;
    off_main(move || workboard::make_recurring(&dir, &id, choice, clock, by)).await?
}

#[tauri::command]
pub(crate) async fn workboard_delete_archived(
    state: State<'_, ShellState>,
    days: u32,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::delete_archived(&dir, days)).await?
}

/// Undo on the sweep notice: its cards go back to Todo.
#[tauri::command]
pub(crate) async fn workboard_sweep_undo(
    state: State<'_, ShellState>,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::undo_sweep(&dir)).await?
}

/// Dismiss the sweep notice; the cards stay archived.
#[tauri::command]
pub(crate) async fn workboard_sweep_dismiss(
    state: State<'_, ShellState>,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::dismiss_sweep(&dir)).await?
}

/// Settings → Workboard tidy: auto-archive age and the auto-delete choice.
#[tauri::command]
pub(crate) async fn get_workboard_tidy(
    state: State<'_, ShellState>,
) -> Result<workboard::Tidy, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::tidy(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_workboard_tidy(
    state: State<'_, ShellState>,
    auto_delete_days: u32,
) -> Result<workboard::Tidy, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::set_auto_delete(&dir, auto_delete_days)).await?
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn halt_holds_the_next_queued_card() {
        card_chat::clear_for_test();
        let dir = std::env::temp_dir().join(format!("queue-halt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut card = nyx_core::BoardCard::new("Clean the cache", "", "");
        card.status = nyx_core::BoardStatus::Todo;
        card.queued_ms = 1;
        std::fs::write(
            workboard::path(&dir),
            serde_json::to_string(&[card]).unwrap(),
        )
        .unwrap();
        let now = 1_800_000_000_000;
        std::fs::write(
            dir.join(nyx_core::desktop_mcp::HALT_STAMP_FILE),
            now.to_string(),
        )
        .unwrap();
        let mut queue = card_chat::Queue::default();
        let mut look = |at: u64| {
            queue
                .tick(
                    &dir,
                    card_chat::Look {
                        now: at,
                        gate: queue_gate(&dir, false, at),
                        ready: &|| true,
                        new_chat: &|| "shell-held".to_string(),
                        mode: nyx_core::wire::PermissionMode::Auto,
                    },
                )
                .map(|start| start.chat)
        };
        assert_eq!(look(now + 1_000), None);
        assert_eq!(look(now + 60_000), None);
        assert_eq!(
            workboard::load(&dir).unwrap().queue_note.as_deref(),
            Some("Waits while Halt is on.")
        );
        crate::night::note_send(&dir, now + 61_000);
        assert_eq!(look(now + 62_000), None);
        assert_eq!(look(now + 66_000).as_deref(), Some("shell-held"));
        card_chat::clear_for_test();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
