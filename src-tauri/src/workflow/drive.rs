//! The app's side of [`nyx_core::workflow::drive`]: every few seconds it looks
//! at the board and moves each Doing card that runs a workflow on by itself.
//! The doer works a step in the card's own chat (one doer turn at a time, and
//! only when a queued card could start), the step's check runs when that turn
//! ends, and a failed check sends the doer back after its backoff. A person's
//! check parks. While the cabin is open, the cabin host drives its own cards.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use nyx_core::wire::PermissionMode;
use nyx_core::work_file::read_board;
use nyx_core::work_item::append_work_log;
use nyx_core::work_resume::HOST_SHELL;
use nyx_core::work_run::{work_dir, LOG_NOTE, LOG_START};
use nyx_core::work_triage::{queue_wait, QueueGate};
use nyx_core::workflow::drive::{next_move, Move};
use tauri::{AppHandle, Manager};

use super::{review, run_check, CheckEnd, Job};
use crate::{bg_runs, card_chat, chat_client, chat_turn, current, run_resume, settings, workboard};
use crate::{ShellState, Turn};

/// A check that waits on CI is looked at again after this long.
const RECHECK_MS: u64 = 30_000;

pub(crate) fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let mut not_before = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            tick(&app, &mut not_before);
        }
    });
}

/// The cards this tick looks at: none while the cabin is open or Halt holds.
fn board(dir: &Path, now: u64) -> Option<Vec<nyx_core::BoardCard>> {
    if workboard::cabin_open(dir, now) || crate::night::halted(dir, now) {
        return None;
    }
    read_board(&workboard::path(dir)).ok()
}

fn tick(app: &AppHandle, not_before: &mut HashMap<String, u64>) {
    let state = app.state::<ShellState>();
    let dir = state.config_dir.clone();
    let now = nyx_core::now_ms();
    let Some(cards) = board(&dir, now) else {
        return;
    };
    let live = |c: &nyx_core::BoardCard| c.thread_id.as_deref().is_some_and(card_chat::running);
    let mut doer_live = cards.iter().any(|c| c.workflow.is_some() && live(c));
    for card in &cards {
        match next_move(card, HOST_SHELL, live(card), now) {
            Move::Check { .. } => {
                if not_before.get(&card.id).is_some_and(|at| now < *at) {
                    continue;
                }
                match check(&state, &card.id) {
                    Ok(CheckEnd::Waiting) => {
                        not_before.insert(card.id.clone(), now + RECHECK_MS);
                    }
                    Ok(_) => {
                        not_before.remove(&card.id);
                    }
                    Err(why) => {
                        note(
                            &dir,
                            &card.id,
                            now,
                            &format!("its check could not run: {why}"),
                        );
                        not_before.insert(card.id.clone(), now + RECHECK_MS);
                    }
                }
            }
            Move::Dispatch { .. } if !doer_live && may_start(&state, &dir) => {
                match dispatch(app, &state, &card.id, now) {
                    Ok(()) => doer_live = true,
                    Err(why) => note(
                        &dir,
                        &card.id,
                        now,
                        &format!("its next turn could not start: {why}"),
                    ),
                }
            }
            Move::Dispatch { .. } | Move::Wait | Move::Stop => {}
        }
    }
}

fn note(dir: &Path, id: &str, now: u64, text: &str) {
    let _ = append_work_log(&work_dir(dir), id, now, LOG_NOTE, text);
}

fn check(state: &ShellState, id: &str) -> Result<CheckEnd, String> {
    let now = nyx_core::now_ms();
    let workspace = crate::agent::workspace_for(&current(state).workspace);
    let review = |j: &Job, ask: &str, model: &str| review(state, id, j, ask, model, now);
    run_check(&state.config_dir, &workspace, id, None, now, &review).map(|v| v.end)
}

/// The same wait the queue keeps: no chat of yours running, no game held,
/// room for a run and the agent ready.
fn may_start(state: &ShellState, dir: &Path) -> bool {
    let foreground = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|s| s.busy());
    let gate = QueueGate {
        foreground,
        bg_live: bg_runs::live_count() + run_resume::live_count(),
        game: nyx_core::work_chat::queue_game_wait(&nyx_desktop::game_guard::peek()),
        // A check earlier in this tick may have taken a while.
        halted: crate::night::halted(dir, nyx_core::now_ms()),
        agent_ready: chat_client(dir).is_ok(),
        ..Default::default()
    };
    queue_wait(&gate).is_none()
}

fn dispatch(app: &AppHandle, state: &ShellState, id: &str, now: u64) -> Result<(), String> {
    let dir = state.config_dir.clone();
    let mode = match current(state).approvals {
        settings::Approvals::Auto => PermissionMode::Auto,
        settings::Approvals::Always => PermissionMode::AlwaysApprove,
    };
    let new_chat = card_chat::new_chat_id(now);
    let (say, _) = workboard::change(&dir, |cards| {
        let c = cards
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("The card is gone.")?;
        if !matches!(next_move(c, HOST_SHELL, false, now), Move::Dispatch { .. }) {
            return Err("The card moved on.".into());
        }
        let say = nyx_core::work_chat::start_card_chat(
            c,
            &new_chat,
            card_chat::ours,
            HOST_SHELL,
            mode,
            now,
        )?;
        workboard::start_card_run(&dir, cards, id, &say.chat)?;
        Ok(say)
    })?;
    card_chat::start_turn(&say.chat);
    let _ = append_work_log(
        &work_dir(&dir),
        id,
        now,
        LOG_START,
        "started by its workflow",
    );
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<ShellState>();
        // The step's work order: no one typed it.
        let turn = Turn {
            text: say.message,
            typed: nyx_core::Typed::nothing(),
            mode: None,
            attachments: Vec::new(),
            clock: None,
            print_lab_view: None,
            plan: nyx_agent::PlanRunCtx::nyx(nyx_core::wire::PlanTrigger::Workflow),
        };
        let settings = current(&state);
        let stop = chat_turn(app.clone(), &state, say.chat.clone(), turn, settings).await;
        // A turn that ended before chat_turn settled the card still settles it.
        if card_chat::running(&say.chat) {
            card_chat::turn_ended(&state.config_dir, &say.chat, &stop);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halt_holds_the_workflow_driver() {
        let dir = std::env::temp_dir().join(format!("drive-halt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = 1_800_000_000_000;
        workboard::add(&dir, "Fix the tray", "").unwrap();
        let id = super::super::cards(&dir).unwrap()[0].id.clone();
        let vars = [("test_command".to_string(), "cargo test".to_string())].into();
        super::super::attach(&dir, &id, "default", &vars, now).unwrap();
        workboard::change(&dir, |cards| {
            cards[0].status = nyx_core::BoardStatus::InProgress;
            Ok(())
        })
        .unwrap();
        let next = |at| board(&dir, at).map(|cards| next_move(&cards[0], HOST_SHELL, false, at));
        assert_eq!(next(now), Some(Move::Dispatch { step: 0 }));

        std::fs::write(
            dir.join(nyx_core::desktop_mcp::HALT_STAMP_FILE),
            now.to_string(),
        )
        .unwrap();
        assert_eq!(next(now + 5_000), None);
        crate::night::note_send(&dir, now + 6_000);
        assert_eq!(next(now + 10_000), Some(Move::Dispatch { step: 0 }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
