//! Shell host for the board watcher. The loop polls only while the saved
//! toggle is on (it defaults off) and this process holds the scheduler lease.
//! A start writes a chat with the card's project attached and queues one
//! run of it on the Workboard, whose queue waits out Halt and runs one card
//! at a time. It does not approve anything.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_agent::perm::ConfigGuard;
use nyx_agent::{ContentPart, InputItem, Usage};
use nyx_core::board_watch::{tick as tick_board_watch, StartOrder};
use nyx_core::work_triage as wt;
use nyx_core::{BoardStatus, KanbanColumn, ProjectKind};

/// How soon a poll Halt held looks again.
const HALT_RECHECK: Duration = Duration::from_secs(30);

/// Background poll. Does nothing until a saved config turns the watcher on.
pub fn start(config_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("board-watch".into())
        .spawn(move || loop {
            let wait = tick_once(&config_dir);
            std::thread::sleep(wait);
        });
}

fn tick_once(config_dir: &Path) -> Duration {
    let now = nyx_core::now_ms();
    // Under Halt no card is claimed.
    if crate::automations::halt_holds(config_dir, now) {
        return HALT_RECHECK;
    }
    let _pin = nyx_agent::perm::ConfigGuard::set(config_dir);
    let registry = crate::board_watch_cmd::registry();
    let tick = tick_board_watch(
        config_dir,
        &registry,
        now,
        std::process::id(),
        &mut |order| {
            // A Halt during the poll: the watcher releases the card.
            if crate::automations::halt_holds(config_dir, nyx_core::now_ms()) {
                return Err("Stopped by Halt.".into());
            }
            start_code_session(config_dir, order)
        },
    );
    nyx_core::board_watch_wait(&tick)
}

/// Opens a chat bound to the card's project and queues one run in it. A card
/// already queued, running or finished is left as it is. No approval is
/// granted.
pub fn start_code_session(config_dir: &Path, order: &StartOrder) -> Result<String, String> {
    if order.grants_approval() || !matches!(order.permission, nyx_core::StartPermission::Ask) {
        return Err("board watcher never auto-approves".into());
    }
    let nodes = crate::projects::load(config_dir)?;
    let project = nodes
        .iter()
        .find(|node| node.id == order.project_id && node.kind == ProjectKind::Project)
        .ok_or_else(|| format!("no project {}", order.project_id))?;
    if project.path.trim().is_empty() {
        return Err(format!("project {} has no folder", order.project_id));
    }
    let id = session_id(&order.card_key);
    let board = crate::workboard::path(config_dir);
    let queued = |cards: &[nyx_core::BoardCard]| {
        cards
            .iter()
            .any(|c| c.thread_id.as_deref() == Some(id.as_str()))
    };
    if queued(&nyx_core::work_file::read_board(&board)?) {
        return Ok(id);
    }
    let _config = ConfigGuard::set(config_dir);
    nyx_agent::record_turn(
        &id,
        &project.path,
        "",
        &[InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(order.brief.clone())],
        }],
        &Usage::default(),
        "",
        &order.title,
    )?;
    nyx_agent::rename_session(&id, &order.title)?;
    crate::projects::chat::attach(config_dir, &id, Path::new(&project.path))?;
    let title = match order.title.trim() {
        "" => order.card_id.as_str(),
        title => title,
    };
    let mut card = nyx_core::BoardCard::new(title, &order.url, "");
    card.notes = format!(
        "This is card {} on the project's linked board: {}\nRead the card's full text first (the board_cards tool with with_body, or its link), then do the work it asks for in this project.",
        order.card_id, order.url
    );
    card.status = BoardStatus::Todo;
    card.thread_id = Some(id.clone());
    crate::workboard::change(config_dir, |cards| {
        if queued(cards) {
            return Ok(());
        }
        card.rank = wt::end_rank(cards, KanbanColumn::Todo);
        let card_id = card.id.clone();
        cards.push(card);
        wt::queue_card(cards, &card_id, nyx_core::now_ms())?;
        Ok(())
    })?;
    Ok(id)
}

fn session_id(card_key: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in card_key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("shell-board-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::board_watch::{BoardCard, ProjectBoard};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-board-host-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn save_project(d: &Path) {
        let folder = d.join("repo");
        std::fs::create_dir(&folder).unwrap();
        crate::projects::save(
            d,
            &[nyx_core::ProjectNode {
                id: "proj-1".into(),
                name: "Example".into(),
                kind: ProjectKind::Project,
                path: folder.to_string_lossy().to_string(),
                parent: None,
                open: true,
                remote_url: None,
                preferred_branch: None,
            }],
        )
        .unwrap();
    }

    fn mine_card() -> BoardCard {
        BoardCard {
            id: "card-mine".into(),
            title: "Mine card".into(),
            url: "https://example.com/card-mine".into(),
            assignee: "Code".into(),
            status: "Ready".into(),
        }
    }

    #[test]
    fn a_claimed_card_becomes_a_project_chat_without_an_approval() {
        let d = dir("start");
        save_project(&d);
        let order = StartOrder::new(
            &ProjectBoard::notion("proj-1", "collection://board", "Code"),
            &mine_card(),
        );
        assert!(!order.grants_approval());
        let id = start_code_session(&d, &order).unwrap();
        assert_eq!(id, "shell-board-20388a5d4954401c");
        let rows = crate::history::list(&d);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "shell-board-20388a5d4954401c");
        assert_eq!(rows[0].title, "Mine card");
        assert_eq!(rows[0].project.as_deref(), Some("repo"));
        assert!(crate::projects::chat::folder(&d, &id).is_some());
        let saved = crate::history::load(&d, &id, 20).unwrap();
        assert_eq!(saved.lines.len(), 1);
        assert_eq!(
            saved.lines[0].text,
            "Mine card\nhttps://example.com/card-mine"
        );
        let src = include_str!("board_watch.rs");
        assert!(src.contains("GithubBoard::live()"));
        assert!(src.contains("ObsidianBoard::live()"));
        assert_eq!(nyx_agent::board_github::DELIVERY, "poll");
        assert_eq!(nyx_agent::board_obsidian::DELIVERY, "poll");
        for parts in [["Perm", "Mode"], ["Approve", "Always"]] {
            let needle: String = parts.into_iter().collect();
            assert!(!src.contains(&needle), "{needle} is in the shell watcher");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_same_card_id_on_two_boards_opens_two_sessions() {
        let d = dir("two-boards");
        save_project(&d);
        let first = start_code_session(
            &d,
            &StartOrder::new(
                &ProjectBoard::notion("proj-1", "collection://board", "Code"),
                &mine_card(),
            ),
        )
        .unwrap();
        let second = start_code_session(
            &d,
            &StartOrder::new(
                &ProjectBoard::notion("proj-1", "collection://other", "Code"),
                &mine_card(),
            ),
        )
        .unwrap();
        assert_eq!(first, "shell-board-20388a5d4954401c");
        assert_eq!(second, "shell-board-4f8f2731e35bb54a");
        let mut ids: Vec<String> = crate::history::list(&d)
            .into_iter()
            .map(|row| row.id)
            .collect();
        ids.sort();
        assert_eq!(ids, vec![first, second]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_claimed_card_runs_once_from_the_queue() {
        use crate::card_chat::{Look, Queue};
        use nyx_core::work_triage::QueueGate;
        let d = dir("queue");
        save_project(&d);
        let order = StartOrder::new(
            &ProjectBoard::notion("proj-1", "collection://board", "Code"),
            &mine_card(),
        );
        let id = start_code_session(&d, &order).unwrap();
        assert_eq!(start_code_session(&d, &order).unwrap(), id);
        let board = || nyx_core::work_file::read_board(&crate::workboard::path(&d)).unwrap();
        assert_eq!(board().len(), 1);
        assert_eq!(crate::history::load(&d, &id, 20).unwrap().lines.len(), 1);

        let now = nyx_core::now_ms();
        let mut queue = Queue::default();
        let mut look = |at: u64, halted: bool| {
            queue.tick(
                &d,
                Look {
                    now: at,
                    gate: QueueGate {
                        halted,
                        ..Default::default()
                    },
                    ready: &|| true,
                    new_chat: &|| "shell-other".to_string(),
                    mode: nyx_core::wire::PermissionMode::Auto,
                },
            )
        };
        assert!(look(now, true).is_none());
        assert!(look(now + 10_000, true).is_none());
        assert!(look(now + 11_000, false).is_none());
        let start = look(now + 20_000, false).expect("the queued card starts");
        assert_eq!(start.chat, id);
        assert!(
            start
                .message
                .starts_with("Work on this workboard card: Mine card\n"),
            "{}",
            start.message
        );
        assert!(start.message.contains("https://example.com/card-mine"));

        assert!(crate::card_chat::turn_ended(
            &d,
            &id,
            &Ok("end_turn".into())
        ));
        assert_eq!(board()[0].status, nyx_core::BoardStatus::Done);
        start_code_session(&d, &order).unwrap();
        assert_eq!(board().len(), 1);
        assert!(look(now + 30_000, false).is_none());
        assert!(look(now + 40_000, false).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn halt_holds_the_poll() {
        use nyx_core::board_watch::{activities, set_enabled, upsert_project};
        let d = dir("halt");
        let mut board = ProjectBoard::notion("proj-1", "collection://board", "Code");
        board.provider = "no-such-provider".into();
        upsert_project(&d, board).unwrap();
        set_enabled(&d, true).unwrap();
        let stamp = d.join(nyx_core::desktop_mcp::HALT_STAMP_FILE);
        std::fs::write(&stamp, nyx_core::now_ms().to_string()).unwrap();
        assert_eq!(tick_once(&d), HALT_RECHECK);
        assert!(activities(&d).is_empty());

        std::fs::remove_file(&stamp).unwrap();
        tick_once(&d);
        assert!(activities(&d)
            .iter()
            .any(|a| a.detail == "no board provider no-such-provider"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
