//! Project chat board watcher settings. One row per open project, plus the
//! process-wide on/off toggle. The toggle defaults off. Saving a board does
//! not approve anything.

use std::path::Path;
use std::sync::Arc;

use nyx_agent::board_github::GithubBoard;
use nyx_agent::board_notion::{BoardPick, NotionBoard, NotionCall};
use nyx_agent::board_obsidian::ObsidianBoard;
use nyx_agent::perm::ConfigGuard;
use nyx_core::board_watch::{card_of_session, open_cards, queue_write, Registry, StartedCard};
use nyx_core::{
    load_board_watch, queue_board_write, set_board_watch_enabled, BoardActivity, BoardState,
    ProjectBoard,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::{off_main, workspace, ShellState};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardWatchView {
    pub enabled: bool,
    pub project_id: String,
    pub project_name: String,
    pub provider: String,
    pub board_id: String,
    pub mine: String,
    pub assignee_property: String,
    pub assignee_kind: String,
    pub providers: Vec<String>,
    pub activities: Vec<BoardActivity>,
    /// Cards of this project the watcher started that are not Done or
    /// Blocked yet.
    pub cards: Vec<StartedCard>,
}

/// Project chat's Done or Blocked button on a started card.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardWatchMark {
    pub project_id: String,
    pub card_id: String,
    /// `done` or `blocked`.
    pub state: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardWatchSave {
    pub enabled: bool,
    pub provider: String,
    pub board_id: String,
    pub mine: String,
    pub assignee_property: String,
    pub assignee_kind: String,
}

struct PickerCall;

impl NotionCall for PickerCall {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
        nyx_agent::mcp::notion_picker_call(tool, args)
    }
}

fn providers() -> Vec<String> {
    vec!["notion".into(), "github".into(), "obsidian".into()]
}

fn open_project(config_dir: &Path, workspace: &Path) -> Result<Option<(String, String)>, String> {
    let bound = workspace.to_string_lossy();
    let list = crate::projects::listing(config_dir, &bound)?;
    Ok(list
        .projects
        .into_iter()
        .find(|row| row.current)
        .map(|row| (row.id, row.name)))
}

fn view_from(
    config_dir: &Path,
    project: Option<(String, String)>,
) -> Result<BoardWatchView, String> {
    let config = load_board_watch(config_dir)?;
    let (project_id, project_name) = project.unwrap_or_default();
    let row = config
        .projects
        .iter()
        .find(|row| row.project_id == project_id);
    let cards = open_cards(config_dir, &project_id);
    Ok(BoardWatchView {
        enabled: config.enabled,
        project_id,
        project_name,
        provider: row
            .map(|row| row.provider.clone())
            .unwrap_or_else(|| "notion".into()),
        board_id: row.map(|row| row.board_id.clone()).unwrap_or_default(),
        mine: row.map(|row| row.mine.clone()).unwrap_or_default(),
        assignee_property: row
            .map(|row| row.assignee_property.clone())
            .unwrap_or_else(|| "Assigned".into()),
        assignee_kind: row
            .map(|row| row.assignee_kind.clone())
            .unwrap_or_else(|| "select".into()),
        providers: providers(),
        activities: nyx_core::board_watch_activities(config_dir),
        cards,
    })
}

pub fn view(config_dir: &Path, workspace: &Path) -> Result<BoardWatchView, String> {
    let project = open_project(config_dir, workspace)?;
    view_from(config_dir, project)
}

pub fn save(
    config_dir: &Path,
    workspace: &Path,
    input: BoardWatchSave,
) -> Result<BoardWatchView, String> {
    let project = open_project(config_dir, workspace)?;
    let board_id = input.board_id.trim();
    let mine = input.mine.trim();
    if board_id.is_empty() ^ mine.is_empty() {
        return Err("A board and a mine value are both required.".into());
    }
    if !board_id.is_empty() {
        let Some((project_id, _)) = project.clone() else {
            return Err("Open a project first.".into());
        };
        if input.provider != "notion" && input.provider != "github" && input.provider != "obsidian"
        {
            return Err("That provider is not available yet.".into());
        }
        let github = input.provider == "github";
        let obsidian = input.provider == "obsidian";
        let mut board_id = board_id.to_string();
        if github {
            nyx_agent::board_github::parse_board_id(&board_id)?;
        }
        if obsidian {
            board_id = nyx_agent::board_obsidian::require_board(&board_id)?
                .to_string_lossy()
                .into_owned();
        }
        let kind = if github {
            "assignee"
        } else if obsidian {
            "tag"
        } else if input.assignee_kind == "person" {
            "person"
        } else if input.assignee_kind == "select" || input.assignee_kind.trim().is_empty() {
            "select"
        } else {
            return Err("Assignee kind is select or person.".into());
        };
        let property = input.assignee_property.trim();
        let property = if github {
            "assignee"
        } else if obsidian {
            "tag"
        } else if property.is_empty() {
            "Assigned"
        } else {
            property
        };
        let proj_id = project_id.to_string();
        let next_provider = input.provider.clone();
        let next_mine = mine.to_string();
        let next_prop = property.to_string();
        let next_kind = kind.to_string();
        let has_project = project.is_some();
        nyx_core::board_watch::update_config(config_dir, |cfg| {
            let mut row = if github {
                ProjectBoard::github(&proj_id, &board_id, &next_mine)
            } else if obsidian {
                ProjectBoard::obsidian(&proj_id, &board_id, &next_mine)
            } else {
                ProjectBoard::notion(&proj_id, &board_id, &next_mine)
            };
            if has_project {
                if let Some(existing) = cfg
                    .projects
                    .iter()
                    .find(|r| r.project_id == proj_id)
                    .cloned()
                {
                    row = existing;
                }
            }
            row.provider = next_provider;
            row.board_id = board_id;
            row.mine = next_mine;
            row.assignee_property = next_prop;
            row.assignee_kind = next_kind;
            if let Some(slot) = cfg.projects.iter_mut().find(|r| r.project_id == proj_id) {
                *slot = row;
            } else {
                cfg.projects.push(row);
            }
            cfg.enabled = input.enabled;
        })?;
        return view_from(config_dir, project);
    }
    set_board_watch_enabled(config_dir, input.enabled)?;
    view_from(config_dir, project)
}

/// Writes Done or Blocked on a card the watcher started and nobody marked
/// yet. The board is the one saved for the card's project.
pub fn mark(
    config_dir: &Path,
    workspace: &Path,
    registry: &Registry,
    input: BoardWatchMark,
) -> Result<BoardWatchView, String> {
    let state = match input.state.as_str() {
        "done" => BoardState::Done {
            reason: String::new(),
        },
        "blocked" => BoardState::Blocked {
            reason: String::new(),
        },
        _ => return Err("A card is marked done or blocked.".into()),
    };
    if !open_cards(config_dir, &input.project_id)
        .iter()
        .any(|row| row.card.id == input.card_id)
    {
        return Err("The watcher did not start that card, or it is already marked.".into());
    }
    queue_board_write(
        config_dir,
        registry,
        &input.project_id,
        &input.card_id,
        state,
        None,
        nyx_core::now_ms(),
    )?;
    view(config_dir, workspace)
}

pub fn list_boards(provider: &str, query: &str) -> Result<Vec<BoardPick>, String> {
    if provider == "obsidian" {
        return Ok(ObsidianBoard::live()
            .list_boards(query)?
            .into_iter()
            .map(|hit| BoardPick {
                id: hit.id,
                title: hit.title,
            })
            .collect());
    }
    if provider == "github" {
        return Ok(GithubBoard::live()
            .list_boards(query)?
            .into_iter()
            .map(|hit| BoardPick {
                id: hit.id,
                title: hit.title,
            })
            .collect());
    }
    if provider != "notion" {
        return Err("That provider is not available yet.".into());
    }
    NotionBoard::new(PickerCall).list_boards(query)
}

pub(crate) fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.insert(Arc::new(nyx_agent::board_notion::NotionBoard::live()));
    registry.insert(Arc::new(nyx_agent::board_github::GithubBoard::live()));
    registry.insert(Arc::new(nyx_agent::board_obsidian::ObsidianBoard::live()));
    registry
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
                nyx_core::now_ms(),
            );
        });
}

/// Writes the first pull request link in `gh_output` to the card `session`
/// was started for. False when the session is not a board start or gh
/// printed no link.
pub(crate) fn write_pr(
    config_dir: &Path,
    registry: &Registry,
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

#[tauri::command]
pub async fn board_watch_view(state: State<'_, ShellState>) -> Result<BoardWatchView, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || view(&config, &dir)).await?
}

#[tauri::command]
pub async fn board_watch_save(
    state: State<'_, ShellState>,
    input: BoardWatchSave,
) -> Result<BoardWatchView, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || save(&config, &dir, input)).await?
}

#[tauri::command]
pub async fn board_watch_mark(
    state: State<'_, ShellState>,
    input: BoardWatchMark,
) -> Result<BoardWatchView, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || {
        let _pin = nyx_agent::perm::ConfigGuard::set(&config);
        mark(&config, &dir, &registry(), input)
    })
    .await?
}

#[tauri::command]
pub async fn board_watch_boards(provider: String, query: String) -> Result<Vec<BoardPick>, String> {
    off_main(move || list_boards(&provider, &query)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::board_watch::{BoardCard, ClaimProof};
    use nyx_core::{upsert_board_project, ProjectKind};

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-board-ui-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn project(config: &Path, folder: &Path) {
        crate::projects::save(
            config,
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

    fn input(enabled: bool) -> BoardWatchSave {
        BoardWatchSave {
            enabled,
            provider: "notion".into(),
            board_id: "collection://11111111-1111-1111-1111-111111111111".into(),
            mine: "Code".into(),
            assignee_property: "Assigned".into(),
            assignee_kind: "select".into(),
        }
    }

    #[test]
    fn a_new_project_is_off_and_a_saved_board_survives_the_toggle() {
        let config = dir("cfg");
        let folder = dir("repo");
        project(&config, &folder);
        let first = view(&config, &folder).unwrap();
        assert!(!first.enabled);
        assert_eq!(first.project_id, "proj-1");
        assert_eq!(first.project_name, "Example");
        assert_eq!(first.provider, "notion");
        assert_eq!(first.board_id, "");
        assert_eq!(first.mine, "");
        assert_eq!(first.assignee_property, "Assigned");
        assert_eq!(first.assignee_kind, "select");
        assert_eq!(
            first.providers,
            vec![
                "notion".to_string(),
                "github".to_string(),
                "obsidian".to_string()
            ]
        );
        assert!(first.activities.is_empty());

        let saved = save(&config, &folder, input(false)).unwrap();
        assert!(!saved.enabled);
        assert_eq!(
            saved.board_id,
            "collection://11111111-1111-1111-1111-111111111111"
        );
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_property, "Assigned");

        let on = save(&config, &folder, input(true)).unwrap();
        assert!(on.enabled);
        assert_eq!(on.mine, "Code");
        let off = save(
            &config,
            &folder,
            BoardWatchSave {
                enabled: false,
                ..input(false)
            },
        )
        .unwrap();
        assert!(!off.enabled);
        assert_eq!(off.board_id, on.board_id);
        assert_eq!(off.mine, "Code");
        let again = view(&config, &folder).unwrap();
        assert!(!again.enabled);
        assert_eq!(again.mine, "Code");
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_board_without_a_project_is_refused_and_github_uses_the_saved_token() {
        let config = dir("none");
        let folder = dir("loose");
        let err = save(&config, &folder, input(true)).unwrap_err();
        assert_eq!(err, "Open a project first.");
        assert!(!view(&config, &folder).unwrap().enabled);
        nyx_agent::route::providers::use_vault_for(
            &config,
            std::sync::Arc::new(nyx_agent::route::providers::MemoryVault::default()),
        );
        let _pin = nyx_agent::perm::ConfigGuard::set(&config);
        let boards = list_boards("github", "Example").unwrap_err();
        assert_eq!(boards, "Save a GitHub token first.");
        assert!(list_boards("github", " ").unwrap().is_empty());
        assert!(list_boards("notion", " ").unwrap().is_empty());
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "acme/widgets".into();
        github.mine = "Code".into();
        let saved = save(&config, &folder, github).unwrap_err();
        assert_eq!(saved, "Open a project first.");
        project(&config, &folder);
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "https://evil.example/x".into();
        let bad = save(&config, &folder, github).unwrap_err();
        assert_eq!(bad, "A GitHub board is owner/repo or project:owner/number.");
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "project:acme/4".into();
        let saved = save(&config, &folder, github).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.provider, "github");
        assert_eq!(saved.board_id, "project:acme/4");
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_kind, "assignee");
        assert_eq!(saved.assignee_property, "assignee");
        let src = include_str!("board_watch_cmd.rs");
        for parts in [["Perm", "Mode"], ["Approve", "Always"]] {
            let needle: String = parts.into_iter().collect();
            assert!(!src.contains(&needle), "{needle} is in the board settings");
        }
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Lists one card assigned to Code and keeps each status write with the
    /// card and the PR link it was given.
    #[derive(Default)]
    struct Recorder(std::sync::Mutex<Vec<String>>);

    impl nyx_core::BoardProvider for Recorder {
        fn id(&self) -> &str {
            "notion"
        }
        fn list_mine(&self, _: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
            Ok(vec![BoardCard {
                id: "card-mine".into(),
                title: "Fix login".into(),
                url: "https://example.com/card-mine".into(),
                assignee: "Code".into(),
                status: "Ready".into(),
            }])
        }
        fn claim(&self, _: &ProjectBoard, _: &BoardCard) -> Result<ClaimProof, String> {
            Ok(ClaimProof { confirmed: true })
        }
        fn write_status(
            &self,
            _: &ProjectBoard,
            card: &BoardCard,
            state: &BoardState,
            pr_url: Option<&str>,
        ) -> Result<(), String> {
            let pr = pr_url.unwrap_or("-");
            let line = format!("{} {} {state:?} {pr}", card.id, card.url);
            self.0.lock().unwrap().push(line);
            Ok(())
        }
        fn release(&self, _: &ProjectBoard, _: &BoardCard) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_started_card_takes_its_session_pr_link_and_one_done_press() {
        let config = dir("mark");
        let folder = dir("mark-repo");
        project(&config, &folder);
        upsert_board_project(
            &config,
            ProjectBoard::notion("proj-1", "collection://board", "Code"),
        )
        .unwrap();
        set_board_watch_enabled(&config, true).unwrap();
        let recorder = std::sync::Arc::new(Recorder::default());
        let mut registry = Registry::new();
        registry.insert(recorder.clone());
        let now = nyx_core::now_ms();
        let seen = nyx_core::tick_board_watch(&config, &registry, now, 7, &mut |_| {
            Ok("shell-board-1".into())
        });
        assert_eq!(seen.started.len(), 1);

        let gh = "Creating pull request for fix-login into beta in acme/widgets\n\n\
                  https://github.com/acme/widgets/pull/7\n";
        let write_pr =
            |session: &str, output: &str| write_pr(&config, &registry, session, output, now);
        assert_eq!(write_pr("shell-other", gh), Ok(false));
        assert_eq!(write_pr("shell-board-1", "no link"), Ok(false));
        assert_eq!(write_pr("shell-board-1", gh), Ok(true));
        let shown = view(&config, &folder).unwrap();
        let rows: Vec<(&str, &str, &str)> = shown
            .cards
            .iter()
            .map(|row| {
                (
                    row.card.title.as_str(),
                    row.session.as_str(),
                    row.pr_url.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [(
                "Fix login",
                "shell-board-1",
                "https://github.com/acme/widgets/pull/7"
            )]
        );

        let press = |card_id: &str, state: &str| {
            let input = BoardWatchMark {
                project_id: "proj-1".into(),
                card_id: card_id.into(),
                state: state.into(),
            };
            mark(&config, &folder, &registry, input)
        };
        let not_started = "The watcher did not start that card, or it is already marked.";
        let bad_state = "A card is marked done or blocked.";
        assert_eq!(press("card-mine", "merged").unwrap_err(), bad_state);
        assert_eq!(press("card-other", "done").unwrap_err(), not_started);
        let after = press("card-mine", "done").unwrap();
        assert!(after.cards.is_empty());
        let done = after.activities.last().unwrap();
        assert_eq!(
            (done.kind.as_str(), done.detail.as_str()),
            ("done", "Fix login")
        );
        assert_eq!(press("card-mine", "blocked").unwrap_err(), not_started);
        assert_eq!(
            recorder.0.lock().unwrap().as_slice(),
            [
                "card-mine https://example.com/card-mine InProgress -",
                "card-mine https://example.com/card-mine Pr https://github.com/acme/widgets/pull/7",
                "card-mine https://example.com/card-mine Done { reason: \"\" } -",
            ]
        );
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_obsidian_vault_file_is_the_board() {
        let config = dir("obsidian");
        let folder = dir("obsidian-repo");
        project(&config, &folder);
        let vault = dir("vault");
        let board = vault.join("Code.md");
        std::fs::write(
            &board,
            "---\n\nkanban-plugin: board\n\n---\n\n## Ready\n\n- [ ] Mine #Code ^card-mine\n",
        )
        .unwrap();
        let mut bad = input(false);
        bad.provider = "obsidian".into();
        bad.board_id = "https://evil.example/x.md".into();
        assert_eq!(
            save(&config, &folder, bad).unwrap_err(),
            "An Obsidian board is an absolute path to a kanban markdown file."
        );
        let mut row = input(false);
        row.provider = "obsidian".into();
        row.board_id = board.to_string_lossy().into_owned();
        row.mine = "Code".into();
        let saved = save(&config, &folder, row).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.provider, "obsidian");
        assert_eq!(
            saved.board_id,
            board.canonicalize().unwrap().to_string_lossy()
        );
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_kind, "tag");
        assert_eq!(saved.assignee_property, "tag");
        let hits = list_boards("obsidian", &vault.to_string_lossy()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Code.md");
        assert_eq!(hits[0].id, saved.board_id);
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&vault);
    }
}
