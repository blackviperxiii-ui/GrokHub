//! Shell host for the Code-tab board watcher. The loop polls only while the
//! saved toggle is on (it defaults off) and this process holds the scheduler
//! lease. A start writes a Code session in the project. It does not approve
//! anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use grokhub_agent::perm::ConfigGuard;
use grokhub_agent::{ContentPart, InputItem, Usage};
use grokhub_core::board_watch::{
    card_of_session, queue_write, tick as tick_board_watch, BoardState, Registry as BoardRegistry,
    StartOrder,
};
use grokhub_core::ProjectKind;

/// Background poll. Does nothing until a saved config turns the watcher on.
pub fn start(config_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("board-watch".into())
        .spawn(move || loop {
            let wait = tick_once(&config_dir);
            std::thread::sleep(wait);
        });
}

pub(crate) fn registry() -> BoardRegistry {
    let mut registry = BoardRegistry::new();
    registry.insert(Arc::new(grokhub_agent::board_notion::NotionBoard::live()));
    registry.insert(Arc::new(grokhub_agent::board_github::GithubBoard::live()));
    registry.insert(Arc::new(
        grokhub_agent::board_obsidian::ObsidianBoard::live(),
    ));
    registry
}

fn tick_once(config_dir: &Path) -> Duration {
    let _pin = grokhub_agent::perm::ConfigGuard::set(config_dir);
    let registry = registry();
    let tick = tick_board_watch(
        config_dir,
        &registry,
        grokhub_core::now_ms(),
        std::process::id(),
        &mut |order| start_code_session(config_dir, order),
    );
    grokhub_core::board_watch_wait(&tick)
}

/// Open a Code session for a claimed card. Ask only: no approval is granted.
pub fn start_code_session(config_dir: &Path, order: &StartOrder) -> Result<String, String> {
    if order.grants_approval() || !matches!(order.permission, grokhub_core::StartPermission::Ask) {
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
    let _config = ConfigGuard::set(config_dir);
    grokhub_agent::record_turn(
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
    grokhub_agent::rename_session(&id, &order.title)?;
    crate::code_sessions::Folders::open(config_dir).bind(&id, Path::new(&project.path));
    Ok(id)
}

/// `session` opened its PR and gh printed `gh_output`. When the board watcher
/// started that session, the PR link is written to its card, on another
/// thread so a slow board does not hold the Tasks panel.
pub fn pr_opened(config_dir: &Path, session: &str, gh_output: &str) {
    let config_dir = config_dir.to_path_buf();
    let session = session.to_string();
    let gh_output = gh_output.to_string();
    let _ = std::thread::Builder::new()
        .name("board-pr-link".into())
        .spawn(move || {
            let _pin = ConfigGuard::set(&config_dir);
            let _ = write_pr(
                &config_dir,
                &registry(),
                &session,
                &gh_output,
                grokhub_core::now_ms(),
            );
        });
}

/// Writes the first pull request link in `gh_output` to the card `session`
/// was started for. False when the session is not a board start or gh
/// printed no link.
pub(crate) fn write_pr(
    config_dir: &Path,
    registry: &BoardRegistry,
    session: &str,
    gh_output: &str,
    now_ms: u64,
) -> Result<bool, String> {
    let Some(started) = card_of_session(config_dir, session) else {
        return Ok(false);
    };
    let Some(pr) = crate::sessions_board::extract_prs(gh_output)
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    queue_write(
        config_dir,
        registry,
        &started.project_id,
        &started.card.id,
        BoardState::Pr,
        Some(&pr.url),
        now_ms,
    )?;
    Ok(true)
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
    use grokhub_core::board_watch::{BoardCard, ProjectBoard};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-board-host-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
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
            &[grokhub_core::ProjectNode {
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
    fn a_claimed_card_becomes_a_code_session_without_an_approval() {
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
        assert_eq!(rows[0].project.as_deref(), Some("proj-1"));
        let saved = crate::history::load(&d, &id, 20).unwrap();
        assert_eq!(saved.lines.len(), 1);
        assert_eq!(
            saved.lines[0].text,
            "Mine card\nhttps://example.com/card-mine"
        );
        let src = include_str!("board_watch.rs");
        assert!(src.contains("GithubBoard::live()"));
        assert!(src.contains("ObsidianBoard::live()"));
        assert_eq!(grokhub_agent::board_github::DELIVERY, "poll");
        assert_eq!(grokhub_agent::board_obsidian::DELIVERY, "poll");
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
}
