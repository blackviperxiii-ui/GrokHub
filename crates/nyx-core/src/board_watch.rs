//! Project-chat board watcher (Spec v1, slice S1).
//!
//! Polls a configured board for cards assigned to `mine`, claims each one
//! with a local lease plus a board-side claim, and hands the host a start
//! order. The order is always Ask and never an approval. The toggle defaults
//! off. Hard gates inside a session stay on the normal approval path.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::scheduler_lease::{lease_fresh, read_lease, shell_may_fire, SchedulerLease};
use crate::work_file::write_private_atomic;

pub const CONFIG_FILE: &str = "board-watch.json";
pub const STATE_FILE: &str = "board-watch-state.json";
pub const LEASE_DIR: &str = "board-watch-leases";
/// Default poll. A configured `poll_ms` replaces it.
pub const DEFAULT_POLL_MS: u64 = 5 * 60 * 1000;
/// Backoff stops growing here, or at the poll when the poll is longer.
pub const MAX_BACKOFF_MS: u64 = 30 * 60 * 1000;
pub const LOG_CAP: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_poll")]
    pub poll_ms: u64,
    #[serde(default)]
    pub projects: Vec<ProjectBoard>,
}

fn default_poll() -> u64 {
    DEFAULT_POLL_MS
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_ms: DEFAULT_POLL_MS,
            projects: Vec::new(),
        }
    }
}

/// One project's board. `mine` is the assignee value this watcher may touch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBoard {
    pub project_id: String,
    pub provider: String,
    /// Provider board id (a Notion data source URL, later a GitHub project).
    pub board_id: String,
    pub mine: String,
    #[serde(default = "assigned_property")]
    pub assignee_property: String,
    /// `select` or `person`.
    #[serde(default = "select_kind")]
    pub assignee_kind: String,
    #[serde(default = "status_property")]
    pub status_property: String,
    #[serde(default = "in_progress_label")]
    pub in_progress: String,
    #[serde(default = "done_label")]
    pub done: String,
    #[serde(default = "blocked_label")]
    pub blocked: String,
    #[serde(default = "pr_property")]
    pub pr_property: String,
}

fn assigned_property() -> String {
    "Assigned".into()
}
fn select_kind() -> String {
    "select".into()
}
fn status_property() -> String {
    "Status".into()
}
fn in_progress_label() -> String {
    "In Progress".into()
}
fn done_label() -> String {
    "Done".into()
}
fn blocked_label() -> String {
    "Blocked".into()
}
fn pr_property() -> String {
    "PR".into()
}

impl ProjectBoard {
    pub fn notion(
        project_id: impl Into<String>,
        board_id: impl Into<String>,
        mine: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            provider: "notion".into(),
            board_id: board_id.into(),
            mine: mine.into(),
            assignee_property: assigned_property(),
            assignee_kind: select_kind(),
            status_property: status_property(),
            in_progress: in_progress_label(),
            done: done_label(),
            blocked: blocked_label(),
            pr_property: pr_property(),
        }
    }

    /// GitHub Projects v2 (`project:owner/number`) or a repo's issues (`owner/repo`).
    /// `mine` matches an assignee login or a label name.
    pub fn github(
        project_id: impl Into<String>,
        board_id: impl Into<String>,
        mine: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            provider: "github".into(),
            board_id: board_id.into(),
            mine: mine.into(),
            assignee_property: "assignee".into(),
            assignee_kind: "assignee".into(),
            status_property: status_property(),
            in_progress: in_progress_label(),
            done: done_label(),
            blocked: blocked_label(),
            pr_property: pr_property(),
        }
    }

    /// Obsidian Kanban file. `board_id` is the markdown path. `mine` is a tag.
    pub fn obsidian(
        project_id: impl Into<String>,
        board_id: impl Into<String>,
        mine: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            provider: "obsidian".into(),
            board_id: board_id.into(),
            mine: mine.into(),
            assignee_property: "tag".into(),
            assignee_kind: "tag".into(),
            status_property: status_property(),
            in_progress: in_progress_label(),
            done: done_label(),
            blocked: blocked_label(),
            pr_property: pr_property(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardCard {
    pub id: String,
    pub title: String,
    pub url: String,
    /// The assignee value the provider read. The watcher still checks `mine`.
    pub assignee: String,
    /// Status before this tick's claim.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BoardState {
    InProgress,
    Pr,
    Done { reason: String },
    Blocked { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimProof {
    pub confirmed: bool,
}

/// What the host starts. Always Ask. This is not an approval grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOrder {
    pub project_id: String,
    pub card_id: String,
    /// [`card_key`] of the card. The host keys the card's session on it.
    pub card_key: String,
    pub title: String,
    pub url: String,
    pub permission: StartPermission,
    pub brief: String,
}

/// The only permission a board start carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartPermission {
    Ask,
}

impl StartOrder {
    pub fn new(project: &ProjectBoard, card: &BoardCard) -> Self {
        Self {
            project_id: project.project_id.clone(),
            card_id: card.id.clone(),
            card_key: card_key(project, &card.id),
            title: card.title.clone(),
            url: card.url.clone(),
            permission: StartPermission::Ask,
            brief: format!("{}\n{}", card.title, card.url),
        }
    }

    /// A start never grants an approval. Hard gates stay on the session path.
    pub fn grants_approval(&self) -> bool {
        false
    }
}

pub trait BoardProvider: Send + Sync {
    fn id(&self) -> &str;
    fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String>;
    /// Write In Progress on the card, then read it back. An `Err` leaves no
    /// claim of this call on the board: when the write landed and the read
    /// back failed, the provider puts the listed status back itself. The
    /// watcher does not release the card on the board after an `Err`, since
    /// the error can come before the write while another watcher holds it.
    fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String>;
    fn write_status(
        &self,
        config: &ProjectBoard,
        card: &BoardCard,
        state: &BoardState,
        pr_url: Option<&str>,
    ) -> Result<(), String>;
    fn release(&self, config: &ProjectBoard, card: &BoardCard) -> Result<(), String>;
}

#[derive(Default)]
pub struct Registry {
    providers: BTreeMap<String, Arc<dyn BoardProvider>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, provider: Arc<dyn BoardProvider>) {
        self.providers.insert(provider.id().to_string(), provider);
    }

    pub fn get(&self, id: &str) -> Option<&dyn BoardProvider> {
        self.providers.get(id).map(|p| p.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingWrite {
    project_id: String,
    provider: String,
    card: BoardCard,
    state: BoardState,
    #[serde(default)]
    pr_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub at_ms: u64,
    pub kind: String,
    pub card_id: String,
    pub detail: String,
    /// Card page, when the event has one. Empty for watcher-level lines.
    #[serde(default)]
    pub url: String,
}

/// A card this watcher started, the session the start opened, and what was
/// written back to it since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedCard {
    /// [`card_key`] of the card.
    pub key: String,
    pub project_id: String,
    /// The card as the poll that started it listed it.
    pub card: BoardCard,
    pub session: String,
    /// The PR link written to the card, once its session opened one.
    #[serde(default)]
    pub pr_url: String,
    /// Done or Blocked was written or queued for the card.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WatchState {
    #[serde(default)]
    fails: u32,
    #[serde(default)]
    was_enabled: bool,
    #[serde(default)]
    started: Vec<String>,
    /// Starts saved before cards kept their session have a key in `started`
    /// and no row here.
    #[serde(default)]
    cards: Vec<StartedCard>,
    #[serde(default)]
    pending: Vec<PendingWrite>,
    #[serde(default)]
    log: Vec<Activity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tick {
    pub polled: bool,
    pub started: Vec<StartOrder>,
    pub errors: Vec<String>,
    pub next_wait_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeaseMeta {
    watcher: String,
    pid: u32,
    beat_ms: u64,
}

pub fn load_config(config_dir: &Path) -> Result<WatchConfig, String> {
    let path = config_dir.join(CONFIG_FILE);
    match fs::read_to_string(&path) {
        Ok(raw) if raw.trim().is_empty() => Ok(WatchConfig::default()),
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("board watch config: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WatchConfig::default()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_config(config_dir: &Path, config: &WatchConfig) -> Result<(), String> {
    let raw = serde_json::to_string(config).map_err(|e| e.to_string())?;
    write_private_atomic(&config_dir.join(CONFIG_FILE), raw.as_bytes())
}

static CONFIG_WRITER: Mutex<()> = Mutex::new(());

fn hold_config() -> std::sync::MutexGuard<'static, ()> {
    CONFIG_WRITER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Replace one project's board row. The toggle stays as it was (off when the
/// file is new).
pub fn upsert_project(config_dir: &Path, project: ProjectBoard) -> Result<WatchConfig, String> {
    let _guard = hold_config();
    let mut config = load_config(config_dir)?;
    if let Some(slot) = config
        .projects
        .iter_mut()
        .find(|row| row.project_id == project.project_id)
    {
        *slot = project;
    } else {
        config.projects.push(project);
    }
    save_config(config_dir, &config)?;
    Ok(config)
}

/// Persist the watcher toggle. Project rows are left as they are.
pub fn set_enabled(config_dir: &Path, enabled: bool) -> Result<WatchConfig, String> {
    let _guard = hold_config();
    let mut config = load_config(config_dir)?;
    config.enabled = enabled;
    save_config(config_dir, &config)?;
    Ok(config)
}

/// Atomically apply an optional project update and the enabled flag under one lock.
pub fn update_config(
    config_dir: &Path,
    edit: impl FnOnce(&mut WatchConfig),
) -> Result<WatchConfig, String> {
    let _guard = hold_config();
    let mut config = load_config(config_dir)?;
    edit(&mut config);
    save_config(config_dir, &config)?;
    Ok(config)
}

/// A poll and a write-back from project chat load, change and save the same
/// state file. One runs at a time, so neither drops the other's change.
static STATE_WRITER: Mutex<()> = Mutex::new(());

fn hold_state() -> std::sync::MutexGuard<'static, ()> {
    STATE_WRITER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn load_state(config_dir: &Path) -> WatchState {
    fs::read_to_string(config_dir.join(STATE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(config_dir: &Path, state: &WatchState) {
    if let Ok(raw) = serde_json::to_string(state) {
        let _ = write_private_atomic(&config_dir.join(STATE_FILE), raw.as_bytes());
    }
}

fn note(state: &mut WatchState, at_ms: u64, kind: &str, card_id: &str, detail: impl Into<String>) {
    note_url(state, at_ms, kind, card_id, "", detail);
}

/// A line that repeats an earlier line for its card (same kind and detail)
/// moves to the end with the new time, so a skip, or a claim and its error,
/// logged on every poll keeps one line each and does not push older events
/// out of the log.
fn note_url(
    state: &mut WatchState,
    at_ms: u64,
    kind: &str,
    card_id: &str,
    url: &str,
    detail: impl Into<String>,
) {
    let detail = detail.into();
    if let Some(index) = state
        .log
        .iter()
        .rposition(|row| row.card_id == card_id && row.kind == kind && row.detail == detail)
    {
        state.log.remove(index);
    }
    state.log.push(Activity {
        at_ms,
        kind: kind.to_string(),
        card_id: card_id.to_string(),
        detail,
        url: url.to_string(),
    });
    if state.log.len() > LOG_CAP {
        let drop_n = state.log.len() - LOG_CAP;
        state.log.drain(0..drop_n);
    }
}

pub fn activities(config_dir: &Path) -> Vec<Activity> {
    load_state(config_dir).log
}

/// Cards of `project_id` this watcher started and nobody marked Done or
/// Blocked yet, oldest first.
pub fn open_cards(config_dir: &Path, project_id: &str) -> Vec<StartedCard> {
    load_state(config_dir)
        .cards
        .into_iter()
        .filter(|row| row.project_id == project_id && !row.closed)
        .collect()
}

/// The started card whose start opened `session`.
pub fn card_of_session(config_dir: &Path, session: &str) -> Option<StartedCard> {
    load_state(config_dir)
        .cards
        .into_iter()
        .rev()
        .find(|row| row.session == session)
}

fn remembered_url(state: &WatchState, card_id: &str) -> String {
    state
        .log
        .iter()
        .rev()
        .find(|row| row.card_id == card_id && !row.url.is_empty())
        .map(|row| row.url.clone())
        .unwrap_or_default()
}

/// A successful status write. In Progress stays `write_back`. A PR, Done, or
/// Blocked line uses its own kind so project chat can show it, with the
/// reason, or the card title when there is none.
fn log_write(
    state: &mut WatchState,
    at_ms: u64,
    card: &BoardCard,
    written: &BoardState,
    pr_url: Option<&str>,
    retry: bool,
) {
    let reason_or_title = |reason: &String| {
        if reason.is_empty() {
            card.title.clone()
        } else {
            reason.clone()
        }
    };
    let (kind, detail) = match written {
        BoardState::InProgress => (
            "write_back",
            if retry {
                "retry ok".to_string()
            } else {
                "in progress".to_string()
            },
        ),
        BoardState::Pr => ("pr", pr_url.unwrap_or("").to_string()),
        BoardState::Done { reason } => ("done", reason_or_title(reason)),
        BoardState::Blocked { reason } => ("blocked", reason_or_title(reason)),
    };
    note_url(state, at_ms, kind, &card.id, &card.url, detail);
}

fn backoff_ms(poll_ms: u64, fails: u32) -> u64 {
    if fails == 0 {
        return poll_ms.max(1);
    }
    let shift = fails.min(8);
    poll_ms
        .saturating_mul(1u64 << shift)
        .clamp(poll_ms, MAX_BACKOFF_MS.max(poll_ms))
}

fn lease_key(card_key: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in card_key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn lease_dir(config_dir: &Path, card_key: &str) -> PathBuf {
    config_dir.join(LEASE_DIR).join(lease_key(card_key))
}

fn read_meta(dir: &Path) -> Option<LeaseMeta> {
    serde_json::from_str(&fs::read_to_string(dir.join("meta.json")).ok()?).ok()
}

fn meta_fresh(meta: &LeaseMeta, now_ms: u64) -> bool {
    lease_fresh(
        &SchedulerLease {
            owner: crate::scheduler_lease::LeaseOwner::Shell,
            pid: meta.pid,
            beat_ms: meta.beat_ms,
        },
        now_ms,
    )
}

/// Whether the file at `path` was written within
/// [`crate::scheduler_lease::LEASE_FRESH_MS`] of now by the wall clock. A file
/// time far ahead (a clock that jumped back) is not, so it cannot hold a lease
/// forever, and neither is a file that is gone or has no time.
fn written_within_fresh(path: &Path) -> bool {
    let Ok(written) = fs::metadata(path).and_then(|meta| meta.modified()) else {
        return false;
    };
    let age = match written.elapsed() {
        Ok(age) => age,
        Err(ahead) => ahead.duration(),
    };
    age.as_millis() < u128::from(crate::scheduler_lease::LEASE_FRESH_MS)
}

/// Take the local lease for a [`card_key`]. One winner. A lease older than
/// [`crate::scheduler_lease::LEASE_FRESH_MS`] can be retaken. A meta file
/// that does not parse is left alone while it may still be being written,
/// and retaken once its file time is that old (a crash left it).
pub fn try_acquire(
    config_dir: &Path,
    card_key: &str,
    watcher: &str,
    pid: u32,
    now_ms: u64,
) -> Result<bool, String> {
    let dir = lease_dir(config_dir, card_key);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("meta.json");
    for _ in 0..4 {
        let meta = LeaseMeta {
            watcher: watcher.to_string(),
            pid,
            beat_ms: now_ms,
        };
        let raw = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(raw.as_bytes()).map_err(|e| e.to_string())?;
                return Ok(true);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let Some(held) = read_meta(&dir) else {
                    if written_within_fresh(&path) {
                        return Ok(false);
                    }
                    let _ = fs::remove_file(&path);
                    continue;
                };
                if held.watcher == watcher && meta_fresh(&held, now_ms) {
                    write_private_atomic(&path, raw.as_bytes())?;
                    return Ok(true);
                }
                if meta_fresh(&held, now_ms) {
                    return Ok(false);
                }
                let _ = fs::remove_file(&path);
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

pub fn release_lease(config_dir: &Path, card_key: &str, watcher: &str) {
    let dir = lease_dir(config_dir, card_key);
    if read_meta(&dir).is_some_and(|meta| meta.watcher == watcher) {
        let _ = fs::remove_dir_all(dir);
    }
}

pub fn watcher_id(pid: u32, project_id: &str) -> String {
    format!("{pid}:{project_id}")
}

/// One card on one board: provider, board id and card id. Two projects that
/// watch the same board share it. The same card id on another board does not.
pub fn card_key(project: &ProjectBoard, card_id: &str) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{card_id}",
        project.provider, project.board_id
    )
}

/// `started` holds [`card_key`]s. A bare card id is an entry saved before
/// keys named the board, and still counts so an upgrade restarts nothing.
fn already_started(state: &WatchState, key: &str, card_id: &str) -> bool {
    state.started.iter().any(|id| id == key || id == card_id)
}

/// A board status names a lane when they match after trimming, ignoring ASCII
/// case. An empty lane matches nothing.
fn same_lane(status: &str, lane: &str) -> bool {
    let lane = lane.trim();
    !lane.is_empty() && status.trim().eq_ignore_ascii_case(lane)
}

/// One poll. Toggle off does not call a provider. A provider error is logged
/// and retried on a later tick. Cards in the done or blocked lane are left as
/// they are. A poll starts at most one card, the first that starts in board
/// order; the rest wait for later polls.
pub fn tick(
    config_dir: &Path,
    registry: &Registry,
    now_ms: u64,
    pid: u32,
    starter: &mut dyn FnMut(&StartOrder) -> Result<String, String>,
) -> Tick {
    let _writer = hold_state();
    let config = match load_config(config_dir) {
        Ok(config) => config,
        Err(err) => {
            let mut state = load_state(config_dir);
            state.fails = state.fails.saturating_add(1);
            note(&mut state, now_ms, "error", "", err.clone());
            let wait = backoff_ms(DEFAULT_POLL_MS, state.fails);
            save_state(config_dir, &state);
            return Tick {
                polled: false,
                started: Vec::new(),
                errors: vec![err],
                next_wait_ms: wait,
            };
        }
    };
    let poll = if config.poll_ms == 0 {
        DEFAULT_POLL_MS
    } else {
        config.poll_ms
    };
    let mut state = load_state(config_dir);
    if !config.enabled {
        if state.was_enabled {
            note(
                &mut state,
                now_ms,
                "polling_stopped",
                "",
                "toggle off; claimed cards left as they are",
            );
        }
        state.was_enabled = false;
        save_state(config_dir, &state);
        return Tick {
            polled: false,
            started: Vec::new(),
            errors: Vec::new(),
            next_wait_ms: poll,
        };
    }
    state.was_enabled = true;
    if !shell_may_fire(read_lease(config_dir).as_ref(), pid, now_ms) {
        save_state(config_dir, &state);
        return Tick {
            polled: false,
            started: Vec::new(),
            errors: Vec::new(),
            next_wait_ms: poll,
        };
    }

    let mut started = Vec::new();
    let mut errors = Vec::new();
    retry_pending(
        config_dir,
        registry,
        &config,
        &mut state,
        now_ms,
        &mut errors,
    );

    'poll: for project in &config.projects {
        let Some(provider) = registry.get(&project.provider) else {
            let err = format!("no board provider {}", project.provider);
            errors.push(err.clone());
            note(&mut state, now_ms, "error", "", err);
            continue;
        };
        let cards = match provider.list_mine(project) {
            Ok(cards) => cards,
            Err(err) => {
                errors.push(err.clone());
                note(&mut state, now_ms, "error", "", err);
                continue;
            }
        };
        for card in cards {
            if card.assignee != project.mine {
                note(
                    &mut state,
                    now_ms,
                    "skipped",
                    &card.id,
                    format!("assignee {} is not {}", card.assignee, project.mine),
                );
                continue;
            }
            let key = card_key(project, &card.id);
            if already_started(&state, &key, &card.id) {
                let back_in_queue = !same_lane(&card.status, &project.in_progress)
                    && !same_lane(&card.status, &project.done)
                    && !same_lane(&card.status, &project.blocked);
                if back_in_queue {
                    let detail = match state.cards.iter().find(|row| row.key == key) {
                        Some(row) => {
                            format!("already started in session {}; not restarted", row.session)
                        }
                        None => "already started in an earlier session; not restarted".into(),
                    };
                    note_url(&mut state, now_ms, "skipped", &card.id, &card.url, detail);
                }
                continue;
            }
            if same_lane(&card.status, &project.done) || same_lane(&card.status, &project.blocked) {
                continue;
            }
            let watcher = watcher_id(pid, &project.project_id);
            let held = match try_acquire(config_dir, &key, &watcher, pid, now_ms) {
                Ok(held) => held,
                Err(err) => {
                    errors.push(err.clone());
                    note(&mut state, now_ms, "error", &card.id, err);
                    continue;
                }
            };
            if !held {
                note(&mut state, now_ms, "skipped", &card.id, "lease held");
                continue;
            }
            if same_lane(&card.status, &project.in_progress) {
                release_lease(config_dir, &key, &watcher);
                note(
                    &mut state,
                    now_ms,
                    "skipped",
                    &card.id,
                    "already in progress on the board",
                );
                continue;
            }
            match provider.claim(project, &card) {
                Ok(proof) if proof.confirmed => {
                    note_url(
                        &mut state,
                        now_ms,
                        "claimed",
                        &card.id,
                        &card.url,
                        card.title.clone(),
                    );
                }
                Ok(_) => {
                    release_lease(config_dir, &key, &watcher);
                    note(
                        &mut state,
                        now_ms,
                        "skipped",
                        &card.id,
                        "board claim was not confirmed",
                    );
                    continue;
                }
                Err(err) => {
                    release_lease(config_dir, &key, &watcher);
                    errors.push(err.clone());
                    note_url(&mut state, now_ms, "error", &card.id, &card.url, err);
                    continue;
                }
            }
            let order = StartOrder::new(project, &card);
            debug_assert!(!order.grants_approval());
            match starter(&order) {
                Ok(session) => {
                    note_url(
                        &mut state,
                        now_ms,
                        "started",
                        &card.id,
                        &card.url,
                        format!("session {session}"),
                    );
                    started.push(order);
                    state.cards.push(StartedCard {
                        key: key.clone(),
                        project_id: project.project_id.clone(),
                        card: card.clone(),
                        session,
                        pr_url: String::new(),
                        closed: false,
                    });
                    state.started.push(key);
                    if let Err(err) =
                        provider.write_status(project, &card, &BoardState::InProgress, None)
                    {
                        errors.push(err.clone());
                        note_url(&mut state, now_ms, "write_failed", &card.id, &card.url, err);
                        state.pending.push(PendingWrite {
                            project_id: project.project_id.clone(),
                            provider: project.provider.clone(),
                            card: card.clone(),
                            state: BoardState::InProgress,
                            pr_url: None,
                        });
                    } else {
                        log_write(
                            &mut state,
                            now_ms,
                            &card,
                            &BoardState::InProgress,
                            None,
                            false,
                        );
                    }
                    break 'poll;
                }
                Err(err) => {
                    if let Err(release_err) = provider.release(project, &card) {
                        errors.push(release_err.clone());
                        note(&mut state, now_ms, "error", &card.id, release_err);
                    }
                    release_lease(config_dir, &key, &watcher);
                    errors.push(err.clone());
                    note(&mut state, now_ms, "error", &card.id, err);
                }
            }
        }
    }

    if errors.is_empty() {
        state.fails = 0;
    } else {
        state.fails = state.fails.saturating_add(1);
    }
    let wait = backoff_ms(poll, state.fails);
    save_state(config_dir, &state);
    Tick {
        polled: true,
        started,
        errors,
        next_wait_ms: wait,
    }
}

fn retry_pending(
    _config_dir: &Path,
    registry: &Registry,
    config: &WatchConfig,
    state: &mut WatchState,
    now_ms: u64,
    errors: &mut Vec<String>,
) {
    let pending = std::mem::take(&mut state.pending);
    for item in pending {
        let Some(project) = config
            .projects
            .iter()
            .find(|p| p.project_id == item.project_id && p.provider == item.provider)
        else {
            state.pending.push(item);
            continue;
        };
        let Some(provider) = registry.get(&item.provider) else {
            state.pending.push(item);
            continue;
        };
        match provider.write_status(project, &item.card, &item.state, item.pr_url.as_deref()) {
            Ok(()) => log_write(
                state,
                now_ms,
                &item.card,
                &item.state,
                item.pr_url.as_deref(),
                true,
            ),
            Err(err) => {
                errors.push(err.clone());
                note_url(
                    state,
                    now_ms,
                    "write_failed",
                    &item.card.id,
                    &item.card.url,
                    err,
                );
                state.pending.push(item);
            }
        }
    }
}

/// Record a later PR link or a Done / Blocked line. A failed write is queued.
/// A card this watcher started is written as its poll listed it, and Done or
/// Blocked takes it off [`open_cards`].
pub fn queue_write(
    config_dir: &Path,
    registry: &Registry,
    project_id: &str,
    card_id: &str,
    state_to_write: BoardState,
    pr_url: Option<&str>,
    now_ms: u64,
) -> Result<(), String> {
    let config = load_config(config_dir)?;
    let project = config
        .projects
        .iter()
        .find(|p| p.project_id == project_id)
        .ok_or_else(|| format!("no board config for project {project_id}"))?;
    let _writer = hold_state();
    let mut saved = load_state(config_dir);
    let started = saved
        .cards
        .iter()
        .rposition(|row| row.project_id == project_id && row.card.id == card_id);
    if let Some(row) = started.map(|at| &mut saved.cards[at]) {
        match &state_to_write {
            BoardState::Pr => row.pr_url = pr_url.unwrap_or_default().to_string(),
            BoardState::Done { .. } | BoardState::Blocked { .. } => row.closed = true,
            BoardState::InProgress => {}
        }
    }
    let card = started
        .map(|at| saved.cards[at].card.clone())
        .or_else(|| {
            saved
                .pending
                .iter()
                .find(|p| p.card.id == card_id)
                .map(|p| p.card.clone())
        })
        .unwrap_or_else(|| BoardCard {
            id: card_id.to_string(),
            title: String::new(),
            url: String::new(),
            assignee: project.mine.clone(),
            status: project.in_progress.clone(),
        });
    let provider = registry
        .get(&project.provider)
        .ok_or_else(|| format!("no board provider {}", project.provider))?;
    let url = if card.url.is_empty() {
        remembered_url(&saved, card_id)
    } else {
        card.url.clone()
    };
    let card = BoardCard { url, ..card };
    match provider.write_status(project, &card, &state_to_write, pr_url) {
        Ok(()) => {
            log_write(&mut saved, now_ms, &card, &state_to_write, pr_url, false);
            save_state(config_dir, &saved);
            Ok(())
        }
        Err(err) => {
            note_url(
                &mut saved,
                now_ms,
                "write_failed",
                card_id,
                &card.url,
                err.clone(),
            );
            saved.pending.push(PendingWrite {
                project_id: project.project_id.clone(),
                provider: project.provider.clone(),
                card,
                state: state_to_write,
                pr_url: pr_url.map(str::to_string),
            });
            save_state(config_dir, &saved);
            Ok(())
        }
    }
}

/// Shared contract every provider runs. Literal values, one card named Mine.
pub fn exercise_contract(
    provider: &dyn BoardProvider,
    project: &ProjectBoard,
) -> Result<(), String> {
    let cards = provider.list_mine(project)?;
    if cards.len() != 1 {
        return Err(format!("contract list_mine returned {} cards", cards.len()));
    }
    if cards[0].assignee != project.mine || cards[0].id != "card-mine" {
        return Err(format!(
            "contract card {} assignee {}",
            cards[0].id, cards[0].assignee
        ));
    }
    let proof = provider.claim(project, &cards[0])?;
    if !proof.confirmed {
        return Err("contract claim was not confirmed".into());
    }
    provider.write_status(project, &cards[0], &BoardState::InProgress, None)?;
    provider.write_status(
        project,
        &cards[0],
        &BoardState::Pr,
        Some("https://example.com/pr/1"),
    )?;
    provider.write_status(
        project,
        &cards[0],
        &BoardState::Done {
            reason: "shipped".into(),
        },
        Some("https://example.com/pr/1"),
    )?;
    provider.write_status(
        project,
        &cards[0],
        &BoardState::Blocked {
            reason: "needs a decision".into(),
        },
        None,
    )?;
    provider.release(project, &cards[0])?;
    Ok(())
}

/// How long the host sleeps after a tick. Exposed for the shell loop.
pub fn wait_after(tick: &Tick) -> std::time::Duration {
    std::time::Duration::from_millis(tick.next_wait_ms.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler_lease::{write_lease, LeaseOwner, LEASE_FRESH_MS};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Barrier, Mutex};

    const NOW: u64 = 1_800_000_000_000;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-board-watch-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    struct Script {
        cards: Mutex<Vec<BoardCard>>,
        confirm: std::sync::atomic::AtomicBool,
        fail_write: std::sync::atomic::AtomicBool,
        calls: Mutex<Vec<String>>,
    }

    impl Script {
        fn new(cards: Vec<BoardCard>, confirm: bool) -> Self {
            Self {
                cards: Mutex::new(cards),
                confirm: std::sync::atomic::AtomicBool::new(confirm),
                fail_write: std::sync::atomic::AtomicBool::new(false),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn push(&self, line: impl Into<String>) {
            self.calls.lock().unwrap().push(line.into());
        }
    }

    impl BoardProvider for Script {
        fn id(&self) -> &str {
            "notion"
        }
        fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
            self.push(format!("list {}", config.mine));
            Ok(self.cards.lock().unwrap().clone())
        }
        fn claim(&self, _config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
            self.push(format!("claim {}", card.id));
            Ok(ClaimProof {
                confirmed: self.confirm.load(Ordering::SeqCst),
            })
        }
        fn write_status(
            &self,
            _config: &ProjectBoard,
            card: &BoardCard,
            state: &BoardState,
            pr_url: Option<&str>,
        ) -> Result<(), String> {
            self.push(format!(
                "write {} {} {}",
                card.id,
                match state {
                    BoardState::InProgress => "in-progress",
                    BoardState::Pr => "pr",
                    BoardState::Done { .. } => "done",
                    BoardState::Blocked { .. } => "blocked",
                },
                pr_url.unwrap_or("")
            ));
            if self.fail_write.load(Ordering::SeqCst) {
                return Err("notion write failed".into());
            }
            Ok(())
        }
        fn release(&self, _config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
            self.push(format!("release {}", card.id));
            Ok(())
        }
    }

    fn card(id: &str, assignee: &str, status: &str) -> BoardCard {
        BoardCard {
            id: id.into(),
            title: format!("Card {id}"),
            url: format!("https://example.com/{id}"),
            assignee: assignee.into(),
            status: status.into(),
        }
    }

    /// Keeps each card's status the way a real board does: a claim writes In
    /// Progress and then reads it back, and a release puts the listed status
    /// back. `fail_read_back` makes the read-back fail after the write, and
    /// the claim then puts the listed status back as a provider does.
    /// `fail_list` makes the poll fail. `writes` keeps each status write with
    /// the card it was given.
    struct Board {
        cards: Mutex<Vec<BoardCard>>,
        fail_read_back: std::sync::atomic::AtomicBool,
        fail_list: std::sync::atomic::AtomicBool,
        writes: Mutex<Vec<(BoardCard, BoardState, Option<String>)>>,
    }

    impl Board {
        fn new(cards: Vec<BoardCard>) -> Self {
            Self {
                cards: Mutex::new(cards),
                fail_read_back: std::sync::atomic::AtomicBool::new(false),
                fail_list: std::sync::atomic::AtomicBool::new(false),
                writes: Mutex::new(Vec::new()),
            }
        }

        fn status(&self, id: &str) -> String {
            self.cards
                .lock()
                .unwrap()
                .iter()
                .find(|card| card.id == id)
                .map(|card| card.status.clone())
                .unwrap_or_default()
        }

        fn set(&self, id: &str, status: &str) {
            for card in self.cards.lock().unwrap().iter_mut() {
                if card.id == id {
                    card.status = status.to_string();
                }
            }
        }
    }

    impl BoardProvider for Board {
        fn id(&self) -> &str {
            "notion"
        }
        fn list_mine(&self, _config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
            if self.fail_list.load(Ordering::SeqCst) {
                return Err("Notion connector is not connected".into());
            }
            Ok(self.cards.lock().unwrap().clone())
        }
        fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
            self.set(&card.id, &config.in_progress);
            if self.fail_read_back.load(Ordering::SeqCst) {
                self.set(&card.id, &card.status);
                return Err("notion-fetch timed out".into());
            }
            Ok(ClaimProof { confirmed: true })
        }
        fn write_status(
            &self,
            config: &ProjectBoard,
            card: &BoardCard,
            state: &BoardState,
            pr_url: Option<&str>,
        ) -> Result<(), String> {
            self.writes.lock().unwrap().push((
                card.clone(),
                state.clone(),
                pr_url.map(str::to_string),
            ));
            match state {
                BoardState::InProgress => self.set(&card.id, &config.in_progress),
                BoardState::Pr => {}
                BoardState::Done { .. } => self.set(&card.id, &config.done),
                BoardState::Blocked { .. } => self.set(&card.id, &config.blocked),
            }
            Ok(())
        }
        fn release(&self, _config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
            self.set(&card.id, &card.status);
            Ok(())
        }
    }

    fn log_lines(d: &Path) -> Vec<(String, String, String)> {
        activities(d)
            .into_iter()
            .map(|row| (row.kind, row.card_id, row.detail))
            .collect()
    }

    fn line(kind: &str, card_id: &str, detail: &str) -> (String, String, String) {
        (kind.into(), card_id.into(), detail.into())
    }

    fn project() -> ProjectBoard {
        ProjectBoard::notion("proj-1", "collection://board", "Code")
    }

    fn enabled(d: &Path, projects: Vec<ProjectBoard>) {
        save_config(
            d,
            &WatchConfig {
                enabled: true,
                poll_ms: DEFAULT_POLL_MS,
                projects,
            },
        )
        .unwrap();
    }

    #[test]
    fn a_missing_config_is_off_and_does_not_poll() {
        let d = dir("off");
        let script = Script::new(vec![card("card-mine", "Code", "Ready")], true);
        let mut registry = Registry::new();
        registry.insert(Arc::new(script));
        let mut starts = 0;
        let seen = super::tick(&d, &registry, NOW, 7, &mut |_| {
            starts += 1;
            Ok("shell-1".into())
        });
        assert!(!seen.polled);
        assert!(seen.started.is_empty());
        assert_eq!(starts, 0);
        assert!(!load_config(&d).unwrap().enabled);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn one_poll_claims_only_the_mine_card_and_starts_it_as_ask() {
        let d = dir("mine");
        enabled(&d, vec![project()]);
        let script = Arc::new(Script::new(
            vec![
                card("card-mine", "Code", "Ready"),
                card("card-other", "Cursor", "Ready"),
            ],
            true,
        ));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let seen = super::tick(&d, &registry, NOW, 7, &mut |order| {
            assert_eq!(order.permission, StartPermission::Ask);
            assert!(!order.grants_approval());
            assert_eq!(order.project_id, "proj-1");
            assert_eq!(order.card_id, "card-mine");
            assert_eq!(order.brief, "Card card-mine\nhttps://example.com/card-mine");
            Ok("shell-board-1".into())
        });
        assert!(seen.polled);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(seen.started.len(), 1);
        assert_eq!(seen.next_wait_ms, DEFAULT_POLL_MS);
        let calls = script.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                "list Code".to_string(),
                "claim card-mine".to_string(),
                "write card-mine in-progress ".to_string(),
            ]
        );
        assert!(calls.iter().all(|c| !c.contains("card-other")));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn done_and_blocked_cards_keep_their_lane_and_only_the_ready_card_starts() {
        let d = dir("lanes");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![
            card("card-done", "Code", "Done"),
            card("card-blocked", "Code", "Blocked"),
            card("card-done-spaced", "Code", " done "),
            card("card-blocked-caps", "Code", "BLOCKED"),
            card("card-working", "Code", "in progress"),
            card("card-ready", "Code", "Ready"),
        ]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let mut opened = Vec::new();
        let seen = super::tick(&d, &registry, NOW, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok(format!("shell-{}", order.card_id))
        });
        assert_eq!(opened, vec!["card-ready".to_string()]);
        assert_eq!(seen.started.len(), 1);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(board.status("card-ready"), "In Progress");
        assert_eq!(board.status("card-done"), "Done");
        assert_eq!(board.status("card-blocked"), "Blocked");
        assert_eq!(board.status("card-done-spaced"), " done ");
        assert_eq!(board.status("card-blocked-caps"), "BLOCKED");
        assert_eq!(board.status("card-working"), "in progress");
        assert_eq!(
            log_lines(&d),
            vec![
                line(
                    "skipped",
                    "card-working",
                    "already in progress on the board"
                ),
                line("claimed", "card-ready", "Card card-ready"),
                line("started", "card-ready", "session shell-card-ready"),
                line("write_back", "card-ready", "in progress"),
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_poll_starts_one_ready_card_and_the_next_polls_start_the_rest_in_board_order() {
        let d = dir("one-per-poll");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![
            card("card-1", "Code", "Ready"),
            card("card-2", "Code", "Ready"),
            card("card-3", "Code", "Ready"),
        ]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let mut opened = Vec::new();
        let mut lanes = Vec::new();
        for n in 0..4 {
            let seen = super::tick(&d, &registry, NOW + n * DEFAULT_POLL_MS, 7, &mut |order| {
                Ok(format!("shell-{}", order.card_id))
            });
            assert!(seen.errors.is_empty(), "{:?}", seen.errors);
            opened.push(
                seen.started
                    .iter()
                    .map(|order| order.card_id.clone())
                    .collect::<Vec<_>>(),
            );
            lanes.push(["card-1", "card-2", "card-3"].map(|id| board.status(id)));
        }
        assert_eq!(
            opened,
            vec![
                vec!["card-1".to_string()],
                vec!["card-2".to_string()],
                vec!["card-3".to_string()],
                vec![],
            ]
        );
        assert_eq!(
            lanes,
            vec![
                ["In Progress", "Ready", "Ready"].map(String::from),
                ["In Progress", "In Progress", "Ready"].map(String::from),
                ["In Progress", "In Progress", "In Progress"].map(String::from),
                ["In Progress", "In Progress", "In Progress"].map(String::from),
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_started_card_moved_back_to_ready_logs_its_session_once_and_is_not_restarted() {
        let d = dir("requeued");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![card("card-1", "Code", "Ready")]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let first = super::tick(&d, &registry, NOW, 7, &mut |_| Ok("shell-board-1".into()));
        assert_eq!(first.started.len(), 1);
        board.set("card-1", "Ready");
        for n in 1..=3 {
            let again = super::tick(&d, &registry, NOW + n * DEFAULT_POLL_MS, 7, &mut |_| {
                panic!("restarted")
            });
            assert!(again.started.is_empty());
            assert!(again.errors.is_empty(), "{:?}", again.errors);
        }
        assert_eq!(board.status("card-1"), "Ready");
        assert_eq!(
            log_lines(&d),
            vec![
                line("claimed", "card-1", "Card card-1"),
                line("started", "card-1", "session shell-board-1"),
                line("write_back", "card-1", "in progress"),
                line(
                    "skipped",
                    "card-1",
                    "already started in session shell-board-1; not restarted"
                ),
            ]
        );
        let requeued = activities(&d).pop().unwrap();
        assert_eq!(requeued.url, "https://example.com/card-1");
        assert_eq!(requeued.at_ms, NOW + 3 * DEFAULT_POLL_MS);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_started_card_takes_its_pr_link_then_done_or_blocked_and_leaves_the_open_list() {
        let d = dir("write-back");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![
            card("card-1", "Code", "Ready"),
            card("card-2", "Code", "Ready"),
        ]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        for n in 0..2 {
            super::tick(&d, &registry, NOW + n, 7, &mut |order| {
                Ok(format!("shell-{}", order.card_id))
            });
        }
        let opened: Vec<(String, String, String, String)> = open_cards(&d, "proj-1")
            .into_iter()
            .map(|row| (row.project_id, row.card.id, row.session, row.pr_url))
            .collect();
        let open = |id: &str| {
            (
                "proj-1".to_string(),
                format!("card-{id}"),
                format!("shell-card-{id}"),
                String::new(),
            )
        };
        assert_eq!(opened, vec![open("1"), open("2")]);
        assert!(open_cards(&d, "proj-2").is_empty());
        let started = card_of_session(&d, "shell-card-1").unwrap();
        assert_eq!(started.card, card("card-1", "Code", "Ready"));
        assert_eq!(card_of_session(&d, "shell-elsewhere"), None);

        let write = |id: &str, state: BoardState, pr: Option<&str>, at: u64| {
            queue_write(&d, &registry, "proj-1", id, state, pr, at).unwrap()
        };
        let pr = "https://github.com/acme/widgets/pull/7";
        write("card-1", BoardState::Pr, Some(pr), NOW + 10);
        assert_eq!(open_cards(&d, "proj-1")[0].pr_url, pr);
        let done = BoardState::Done {
            reason: String::new(),
        };
        write("card-1", done.clone(), None, NOW + 11);
        let blocked = BoardState::Blocked {
            reason: String::new(),
        };
        write("card-2", blocked.clone(), None, NOW + 12);

        assert_eq!(board.status("card-1"), "Done");
        assert_eq!(board.status("card-2"), "Blocked");
        assert!(open_cards(&d, "proj-1").is_empty());
        let writes = board.writes.lock().unwrap().clone();
        assert_eq!(
            writes[2..],
            [
                (
                    card("card-1", "Code", "Ready"),
                    BoardState::Pr,
                    Some(pr.to_string())
                ),
                (card("card-1", "Code", "Ready"), done, None),
                (card("card-2", "Code", "Ready"), blocked, None),
            ]
        );
        let log = log_lines(&d);
        assert_eq!(
            log[log.len() - 3..],
            [
                line("pr", "card-1", pr),
                line("done", "card-1", "Card card-1"),
                line("blocked", "card-2", "Card card-2"),
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_bare_started_id_still_counts_and_two_projects_on_one_board_start_its_card_once() {
        let d = dir("bare-id");
        enabled(&d, vec![project()]);
        fs::write(d.join(STATE_FILE), r#"{"started":["card-mine"]}"#).unwrap();
        let script = Arc::new(Script::new(vec![card("card-mine", "Code", "Ready")], true));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let upgraded = super::tick(&d, &registry, NOW, 7, &mut |_| panic!("restarted"));
        assert!(upgraded.started.is_empty());
        assert_eq!(script.calls.lock().unwrap().as_slice(), ["list Code"]);

        let d2 = dir("shared-board");
        enabled(
            &d2,
            vec![
                project(),
                ProjectBoard::notion("proj-2", "collection://board", "Code"),
            ],
        );
        script.calls.lock().unwrap().clear();
        let mut opened = Vec::new();
        let seen = super::tick(&d2, &registry, NOW, 7, &mut |order| {
            opened.push((order.project_id.clone(), order.card_key.clone()));
            Ok("shell-board-1".into())
        });
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(
            opened,
            vec![(
                "proj-1".to_string(),
                "notion\u{1f}collection://board\u{1f}card-mine".to_string()
            )]
        );
        assert_eq!(
            script.calls.lock().unwrap().as_slice(),
            [
                "list Code",
                "claim card-mine",
                "write card-mine in-progress "
            ]
        );
        let next = super::tick(&d2, &registry, NOW + DEFAULT_POLL_MS, 7, &mut |_| {
            panic!("started twice")
        });
        assert!(next.started.is_empty());
        assert_eq!(
            script.calls.lock().unwrap().as_slice(),
            [
                "list Code",
                "claim card-mine",
                "write card-mine in-progress ",
                "list Code",
                "list Code"
            ]
        );
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&d2);
    }

    #[test]
    fn a_skip_repeated_every_poll_keeps_one_line_and_the_started_line_stays() {
        let d = dir("repeat-skip");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![
            card("card-mine", "Code", "Ready"),
            card("card-a", "Code", "In Progress"),
            card("card-b", "Code", "In Progress"),
        ]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let mut now = NOW;
        for _ in 0..120 {
            super::tick(&d, &registry, now, 7, &mut |_| Ok("shell-board-1".into()));
            now += DEFAULT_POLL_MS;
        }
        let last = now - DEFAULT_POLL_MS;
        assert_eq!(
            log_lines(&d),
            vec![
                line("claimed", "card-mine", "Card card-mine"),
                line("started", "card-mine", "session shell-board-1"),
                line("write_back", "card-mine", "in progress"),
                line("skipped", "card-a", "already in progress on the board"),
                line("skipped", "card-b", "already in progress on the board"),
            ]
        );
        let times: Vec<u64> = activities(&d).iter().map(|row| row.at_ms).collect();
        assert_eq!(times, vec![NOW, NOW, NOW, last, last]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_empty_lease_file_left_by_a_crash_goes_stale_and_a_new_one_still_holds() {
        let d = dir("empty-lease");
        enabled(&d, vec![project()]);
        let now = crate::now_ms();
        let ten_days = std::time::Duration::from_secs(10 * 24 * 60 * 60);
        for (id, age) in [
            ("card-old", ten_days),
            ("card-new", std::time::Duration::ZERO),
        ] {
            let lease = lease_dir(&d, &card_key(&project(), id));
            fs::create_dir_all(&lease).unwrap();
            let file = fs::File::create(lease.join("meta.json")).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        let board = Arc::new(Board::new(vec![
            card("card-new", "Code", "Ready"),
            card("card-old", "Code", "Ready"),
        ]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let mut opened = Vec::new();
        let seen = super::tick(&d, &registry, now, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok("shell-board-1".into())
        });
        assert_eq!(opened, vec!["card-old".to_string()]);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(board.status("card-new"), "Ready");
        assert_eq!(
            log_lines(&d),
            vec![
                line("skipped", "card-new", "lease held"),
                line("claimed", "card-old", "Card card-old"),
                line("started", "card-old", "session shell-board-1"),
                line("write_back", "card-old", "in progress"),
            ]
        );
        let held = read_meta(&lease_dir(&d, &card_key(&project(), "card-old"))).unwrap();
        assert_eq!(held.watcher, "7:proj-1");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failed_claim_read_back_puts_the_card_back_and_the_next_poll_starts_it() {
        let d = dir("read-back");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![card("card-ready", "Code", "Ready")]));
        board.fail_read_back.store(true, Ordering::SeqCst);
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let first = super::tick(&d, &registry, NOW, 7, &mut |_| panic!("started"));
        assert_eq!(first.errors, vec!["notion-fetch timed out".to_string()]);
        assert_eq!(board.status("card-ready"), "Ready");
        assert_eq!(
            log_lines(&d),
            vec![line("error", "card-ready", "notion-fetch timed out")]
        );

        board.fail_read_back.store(false, Ordering::SeqCst);
        let mut opened = Vec::new();
        let second = super::tick(&d, &registry, NOW + DEFAULT_POLL_MS, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok("shell-board-1".into())
        });
        assert_eq!(opened, vec!["card-ready".to_string()]);
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(board.status("card-ready"), "In Progress");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_claim_or_start_that_fails_every_poll_keeps_one_line_per_error_and_the_started_lines() {
        let d = dir("repeat-fail");
        enabled(&d, vec![project()]);
        let board = Arc::new(Board::new(vec![card("card-mine", "Code", "Ready")]));
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let mut started = 0;
        let mut poll = |at: u64, open: &mut dyn FnMut(&StartOrder) -> Result<String, String>| {
            started += super::tick(&d, &registry, at, 7, open).started.len();
        };
        poll(NOW, &mut |_| Ok("shell-board-1".into()));

        board
            .cards
            .lock()
            .unwrap()
            .push(card("card-bad", "Code", "Ready"));
        board.fail_read_back.store(true, Ordering::SeqCst);
        for n in 1..=120 {
            poll(NOW + n * DEFAULT_POLL_MS, &mut |_| panic!("started"));
        }
        board.fail_read_back.store(false, Ordering::SeqCst);
        for n in 121..=240 {
            poll(NOW + n * DEFAULT_POLL_MS, &mut |_| {
                Err("the shell could not open a session".into())
            });
        }
        assert_eq!(started, 1);
        assert_eq!(board.status("card-bad"), "Ready");
        assert_eq!(
            log_lines(&d),
            vec![
                line("claimed", "card-mine", "Card card-mine"),
                line("started", "card-mine", "session shell-board-1"),
                line("write_back", "card-mine", "in progress"),
                line("error", "card-bad", "notion-fetch timed out"),
                line("claimed", "card-bad", "Card card-bad"),
                line("error", "card-bad", "the shell could not open a session"),
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_poll_longer_than_the_backoff_cap_waits_one_poll_after_a_failure() {
        let d = dir("long-poll");
        save_config(
            &d,
            &WatchConfig {
                enabled: true,
                poll_ms: 3_600_000,
                projects: vec![project()],
            },
        )
        .unwrap();
        let board = Arc::new(Board::new(vec![card("card-ready", "Code", "Ready")]));
        board.fail_list.store(true, Ordering::SeqCst);
        let mut registry = Registry::new();
        registry.insert(board.clone());
        let first = super::tick(&d, &registry, NOW, 7, &mut |_| panic!("started"));
        assert_eq!(
            first.errors,
            vec!["Notion connector is not connected".to_string()]
        );
        assert_eq!(first.next_wait_ms, 3_600_000);
        let second = super::tick(&d, &registry, NOW + 3_600_000, 7, &mut |_| {
            panic!("started")
        });
        assert_eq!(second.next_wait_ms, 3_600_000);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unconfirmed_claim_does_not_start_and_a_failed_write_is_retried() {
        let d = dir("retry");
        enabled(&d, vec![project()]);
        let script = Arc::new(Script::new(vec![card("card-mine", "Code", "Ready")], false));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let seen = super::tick(&d, &registry, NOW, 7, &mut |_| panic!("started"));
        assert!(seen.started.is_empty());
        assert_eq!(
            script.calls.lock().unwrap().as_slice(),
            ["list Code".to_string(), "claim card-mine".to_string()]
        );

        script.confirm.store(true, Ordering::SeqCst);
        script.fail_write.store(true, Ordering::SeqCst);
        // Drop the lease the unconfirmed claim released; the next tick acquires it.
        let seen = super::tick(&d, &registry, NOW + 1, 7, &mut |_| {
            Ok("shell-board-1".into())
        });
        assert_eq!(seen.started.len(), 1);
        assert_eq!(seen.errors, vec!["notion write failed".to_string()]);
        assert_eq!(seen.next_wait_ms, DEFAULT_POLL_MS * 2);
        let kinds: Vec<String> = activities(&d).into_iter().map(|a| a.kind).collect();
        assert!(kinds.iter().any(|k| k == "write_failed"));
        assert!(kinds.iter().any(|k| k == "started"));

        script.fail_write.store(false, Ordering::SeqCst);
        script.cards.lock().unwrap().clear();
        let seen = super::tick(&d, &registry, NOW + 2, 7, &mut |_| panic!("second start"));
        assert!(seen.started.is_empty(), "{:?}", seen.started);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(seen.next_wait_ms, DEFAULT_POLL_MS);
        let calls = script.calls.lock().unwrap().clone();
        assert!(calls.iter().any(|c| c == "write card-mine in-progress "));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn toggle_off_stops_within_one_tick_and_keeps_the_lease() {
        let d = dir("toggle");
        enabled(&d, vec![project()]);
        let script = Arc::new(Script::new(vec![card("card-mine", "Code", "Ready")], true));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let seen = super::tick(&d, &registry, NOW, 7, &mut |_| Ok("shell-1".into()));
        assert_eq!(seen.started.len(), 1);
        let lease = lease_dir(&d, &card_key(&project(), "card-mine"));
        assert!(lease.join("meta.json").is_file());

        save_config(
            &d,
            &WatchConfig {
                enabled: false,
                poll_ms: 12_000,
                projects: vec![project()],
            },
        )
        .unwrap();
        script.calls.lock().unwrap().clear();
        let seen = super::tick(&d, &registry, NOW + 1, 7, &mut |_| {
            panic!("polled while off")
        });
        assert!(!seen.polled);
        assert_eq!(seen.next_wait_ms, 12_000);
        assert!(script.calls.lock().unwrap().is_empty());
        assert!(lease.join("meta.json").is_file(), "claimed card stays");
        let stopped = activities(&d).iter().any(|a| a.kind == "polling_stopped");
        assert!(stopped);
        let again = load_config(&d).unwrap();
        assert!(!again.enabled);
        assert_eq!(again.poll_ms, 12_000);
        assert_eq!(again.projects[0].mine, "Code");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_saved_project_stays_off_until_the_toggle_and_then_claims_only_mine() {
        let d = dir("wired");
        let saved = upsert_project(&d, project()).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.projects.len(), 1);
        assert_eq!(saved.projects[0].provider, "notion");
        assert_eq!(saved.projects[0].board_id, "collection://board");
        assert_eq!(saved.projects[0].mine, "Code");
        let script = Arc::new(Script::new(
            vec![
                card("card-mine", "Code", "Ready"),
                card("card-other", "Cursor", "Ready"),
            ],
            true,
        ));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let idle = super::tick(&d, &registry, NOW, 7, &mut |_| panic!("off"));
        assert!(!idle.polled);
        assert!(script.calls.lock().unwrap().is_empty());

        let on = set_enabled(&d, true).unwrap();
        assert!(on.enabled);
        assert_eq!(on.projects[0].mine, "Code");
        let seen = super::tick(&d, &registry, NOW + 1, 7, &mut |order| {
            assert!(!order.grants_approval());
            assert_eq!(order.permission, StartPermission::Ask);
            assert_eq!(order.card_id, "card-mine");
            Ok("shell-board-1".into())
        });
        assert_eq!(seen.started.len(), 1);
        let calls = script.calls.lock().unwrap().clone();
        assert!(calls.iter().all(|line| !line.contains("card-other")));
        let claimed = activities(&d)
            .into_iter()
            .find(|row| row.kind == "claimed")
            .unwrap();
        assert_eq!(claimed.card_id, "card-mine");
        assert_eq!(claimed.detail, "Card card-mine");
        assert_eq!(claimed.url, "https://example.com/card-mine");
        assert_eq!(claimed.at_ms, NOW + 1);

        let pr = queue_write(
            &d,
            &registry,
            "proj-1",
            "card-mine",
            BoardState::Pr,
            Some("https://example.com/pr/9"),
            NOW + 2,
        );
        assert!(pr.is_ok());
        let done = queue_write(
            &d,
            &registry,
            "proj-1",
            "card-mine",
            BoardState::Done {
                reason: "shipped".into(),
            },
            Some("https://example.com/pr/9"),
            NOW + 3,
        );
        assert!(done.is_ok());
        let blocked = queue_write(
            &d,
            &registry,
            "proj-1",
            "card-other",
            BoardState::Blocked {
                reason: "needs a decision".into(),
            },
            None,
            NOW + 4,
        );
        assert!(blocked.is_ok());
        let log = activities(&d);
        let pr_row = log.iter().find(|row| row.kind == "pr").unwrap();
        assert_eq!(pr_row.detail, "https://example.com/pr/9");
        assert_eq!(pr_row.url, "https://example.com/card-mine");
        assert_eq!(pr_row.at_ms, NOW + 2);
        let done_row = log.iter().find(|row| row.kind == "done").unwrap();
        assert_eq!(done_row.detail, "shipped");
        assert_eq!(done_row.url, "https://example.com/card-mine");
        let blocked_row = log.iter().find(|row| row.kind == "blocked").unwrap();
        assert_eq!(blocked_row.card_id, "card-other");
        assert_eq!(blocked_row.detail, "needs a decision");
        assert_eq!(blocked_row.url, "");

        let off = set_enabled(&d, false).unwrap();
        assert!(!off.enabled);
        assert_eq!(off.projects[0].board_id, "collection://board");
        assert_eq!(load_config(&d).unwrap().projects[0].mine, "Code");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn two_claims_race_and_a_stale_lease_can_be_retaken() {
        let d = dir("race");
        let wins = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));
        let mut threads = Vec::new();
        for name in ["left", "right"] {
            let d = d.clone();
            let wins = wins.clone();
            let barrier = barrier.clone();
            let watcher = name.to_string();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                if try_acquire(&d, "card-mine", &watcher, 3, NOW).unwrap() {
                    wins.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(wins.load(Ordering::SeqCst), 1);

        let stale_at = NOW;
        let d2 = dir("stale");
        assert!(try_acquire(&d2, "card-mine", "first", 3, stale_at).unwrap());
        assert!(!try_acquire(&d2, "card-mine", "second", 4, stale_at + 1_000).unwrap());
        assert!(try_acquire(&d2, "card-mine", "second", 4, stale_at + LEASE_FRESH_MS).unwrap());
        let meta = read_meta(&lease_dir(&d2, "card-mine")).unwrap();
        assert_eq!(meta.watcher, "second");
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&d2);
    }

    #[test]
    fn the_shell_defers_while_another_lease_is_fresh_and_a_contract_provider_passes() {
        let d = dir("cabin");
        enabled(&d, vec![project()]);
        write_lease(
            &d,
            &SchedulerLease {
                owner: LeaseOwner::Cabin,
                pid: 99,
                beat_ms: NOW,
            },
        )
        .unwrap();
        let script = Arc::new(Script::new(vec![card("card-mine", "Code", "Ready")], true));
        let mut registry = Registry::new();
        registry.insert(script.clone());
        let seen = super::tick(&d, &registry, NOW + 1_000, 7, &mut |_| panic!("fired"));
        assert!(!seen.polled);
        assert!(script.calls.lock().unwrap().is_empty());

        let provider = ContractProvider {
            calls: Mutex::new(Vec::new()),
        };
        exercise_contract(&provider, &project()).unwrap();
        assert_eq!(
            provider.calls.lock().unwrap().as_slice(),
            [
                "list".to_string(),
                "claim".to_string(),
                "in-progress".to_string(),
                "pr https://example.com/pr/1".to_string(),
                "done shipped".to_string(),
                "blocked needs a decision".to_string(),
                "release".to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    struct ContractProvider {
        calls: Mutex<Vec<String>>,
    }

    impl BoardProvider for ContractProvider {
        fn id(&self) -> &str {
            "memory"
        }
        fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
            self.calls.lock().unwrap().push("list".into());
            assert_eq!(config.mine, "Code");
            Ok(vec![card("card-mine", "Code", "Ready")])
        }
        fn claim(&self, _config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
            assert_eq!(card.id, "card-mine");
            self.calls.lock().unwrap().push("claim".into());
            Ok(ClaimProof { confirmed: true })
        }
        fn write_status(
            &self,
            _config: &ProjectBoard,
            _card: &BoardCard,
            state: &BoardState,
            pr_url: Option<&str>,
        ) -> Result<(), String> {
            let line = match state {
                BoardState::InProgress => "in-progress".to_string(),
                BoardState::Pr => format!("pr {}", pr_url.unwrap()),
                BoardState::Done { reason } => format!("done {reason}"),
                BoardState::Blocked { reason } => format!("blocked {reason}"),
            };
            self.calls.lock().unwrap().push(line);
            Ok(())
        }
        fn release(&self, _config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
            assert_eq!(card.status, "Ready");
            self.calls.lock().unwrap().push("release".into());
            Ok(())
        }
    }
}
