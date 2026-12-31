//! Workboard (shell parity): the cabin's kanban of cards from the same
//! `workboard.json`, with the same `nyx_core::workboard` types and rules,
//! so a card added or moved in either shows in both. Work puts the card's
//! first message in the main chat box and moves the card to Doing; nothing
//! is sent for you. Each card also has its own chat (Say, Stop), and queued
//! cards start on their own once nothing else runs (`card_chat.rs`).
//!
//! Every change goes through `nyx_core::work_file`: the one board lock
//! that the cabin, the shell and the agent's `work_*` tools all take, a
//! re-read under it, and the per-card merge (the higher `rev` wins), so no
//! writer loses another's change. A file that does not parse is an error and
//! is never written over. A change that changes nothing writes nothing.
//!
//! The page shows each card's steps, where it left off and who owns it. A
//! card's progress log is read only when the card is opened, and only its
//! tail. Resume only drafts a short first message that you send yourself.
//!
//! Token budget (KB-04): all of this is local file work. Nothing here reaches
//! a prompt or the tool list.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use nyx_agent::web_origin::{self, CardPart, RunOrigin};
use nyx_core::scheduler_lease::{lease_fresh, read_lease, LeaseOwner};
use nyx_core::work_file::{
    board_stamp, delete_archived_board, read_board, read_tidy, read_work_log_tail,
    set_auto_delete_days, sweep_board, update_board, TidyRun,
};
use nyx_core::work_item::{remove_work_log, DAY_MS, IDLE_ARCHIVE_MS, SWEEP_EVERY_MS};
use nyx_core::work_resume as res;
use nyx_core::work_triage::{self as wt, end_rank, in_column};
use nyx_core::workflow::{GateKind, Verdict};
use nyx_core::{
    BoardCard, BoardStatus, KanbanColumn, StepStatus, WorkKind, WorkLogEvent, WorkOrigin,
};
use serde::{Deserialize, Serialize};

pub const FILE: &str = "workboard.json";
/// The cabin's caps on a card's title and detail.
const TITLE_MAX: usize = 120;
const DETAIL_MAX: usize = 2000;
/// Lines the log shows, newest last (the cabin's drawer shows as many).
pub const LOG_LINES: usize = 20;
/// Most of a progress log the page reads: its tail, never the whole file.
pub const LOG_READ_MAX: u64 = 32 * 1024;
pub const GONE: &str = "That card is gone. The page now shows what is left.";

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

fn work_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("work")
}

/// A column on the page: the Follow up row, then the four kanban columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Lane {
    FollowUp,
    Todo,
    Doing,
    Blocked,
    Done,
}

impl Lane {
    /// In the order the page shows them.
    pub const ALL: [Lane; 5] = [
        Lane::FollowUp,
        Lane::Todo,
        Lane::Doing,
        Lane::Blocked,
        Lane::Done,
    ];

    fn column(self) -> KanbanColumn {
        match self {
            Self::FollowUp => KanbanColumn::FollowUp,
            Self::Todo => KanbanColumn::Todo,
            Self::Doing => KanbanColumn::Doing,
            Self::Blocked => KanbanColumn::Blocked,
            Self::Done => KanbanColumn::Done,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub text: String,
    /// planned, doing, done, skipped or failed.
    pub status: &'static str,
    /// Optional brief note explaining how this step is done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
    /// A workflow step's check; a plain step has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<StepCheck>,
}

/// What the card face shows of a step's check: its kind, whether it waits for
/// your yes, how often it ran and the newest verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCheck {
    pub kind: GateKind,
    pub needs_you: bool,
    pub attempts: u32,
    pub verdict: Option<Verdict>,
}

/// The workflow a card runs, as its face names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFace {
    pub name: String,
    pub retry_max: u32,
    /// Why later steps re-opened, until they pass again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOff {
    pub goal: String,
    pub next: String,
    pub blocker: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// Your notes for the agent; Work hands them over.
    pub notes: String,
    pub priority: String,
    /// A new report you have not opened yet.
    pub fresh: bool,
    /// A Follow up card's latest report from its automation.
    pub report: String,
    /// What the card's last background run came back with. Results live on
    /// the card; the shell has no cabin chat to send it into, so it shows only.
    pub result: String,
    /// "Agent" or "You", as the cabin's badge reads.
    pub owner: &'static str,
    /// Automation, Background, Episode or Flow; a plain task has none.
    pub kind: Option<&'static str>,
    /// Where the work left off, the same line the cabin shows.
    pub left_off: Option<String>,
    pub steps: Vec<Step>,
    pub checkpoint: Option<LeftOff>,
    /// Steps done (or skipped) and in all; the column's place without steps.
    pub progress: [u32; 2],
    /// A paused or interrupted run: Resume and Hand back apply.
    pub can_resume: bool,
    /// The chat that works it: this app's own when `card_chat::ours`, else
    /// the cabin's.
    pub chat: Option<String>,
    /// Its chat runs a turn now: the card shows Stop.
    pub running: bool,
    pub updated_ms: u64,
    /// When it was archived; 0 for a card on the board.
    pub archived_ms: u64,
    /// "Queued", "Queued · 2nd": waiting for the agent. None when not queued.
    pub queued: Option<String>,
    /// The playbook, recipe or automation started on it: "Playbook · Linux repair".
    pub flow: Option<String>,
    /// You edited the steps, so the agent works from your version.
    pub user_steps: bool,
    /// The steps as the editor shows them, one a line with its mark.
    pub steps_text: String,
    /// When this card is due, as unix ms. None when it has no due time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_at: Option<u64>,
    /// The card as one mission (Doing or Blocked): checklist, status and
    /// header, projected from its steps, checkpoint and newest outcome.
    pub mission: Option<nyx_core::MissionView>,
    /// The gated workflow it runs; none on a plain card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowFace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub lane: Lane,
    pub label: String,
    pub cards: Vec<Card>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Follow up first (newest run first), then Todo, Doing, Blocked, Done.
    pub columns: Vec<Column>,
    /// Archived cards, off the board, newest first.
    pub archived: Vec<Card>,
    /// The file's mtime, for the view's change check.
    pub stamp: u64,
    /// The shell's last sweep archived these cards and you have not undone or
    /// dismissed it. Only cards still archived count.
    pub swept: Option<Swept>,
    /// Why the next queued card waits, while the cabin is closed (it starts
    /// them itself while open).
    pub queue_note: Option<String>,
    /// The id of the card this call added: set only by [`add_by`], so the
    /// caller names its own card, not whichever card is new since it looked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<String>,
}

/// One sweep's notice: "Archived 2 finished cards", with Undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Swept {
    pub text: String,
    pub ids: Vec<String>,
    pub at: u64,
}

/// Settings → Workboard tidy, as both apps show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tidy {
    /// Days with no activity before the sweep archives a card. Fixed.
    pub auto_archive_days: u32,
    /// 0 is off (the default); else 30 or 90.
    pub auto_delete_days: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Act {
    Edit {
        title: String,
        detail: String,
    },
    Notes {
        notes: String,
    },
    /// To the end of a column.
    Move {
        to: Lane,
    },
    /// One place up or down in its column, through `rank` like the cabin.
    Rank {
        up: bool,
    },
    /// A paused run becomes yours: back to Todo, and the sweep leaves it.
    HandBack,
    Archive,
    Restore,
    /// For good, with its progress log. The UI asks first.
    Delete,
    /// Agent: do this → Queue. It starts on its own once nothing else runs.
    Queue,
    Unqueue,
    /// "high", "normal" or "low".
    Priority {
        priority: String,
    },
    /// To Blocked, with the reason written into the checkpoint.
    Block {
        reason: String,
    },
    Unblock,
    /// Your edit of the steps, one a line.
    Steps {
        text: String,
    },
    /// Flip step `index` between done and open, syncing any linked chat.
    ToggleStep {
        index: usize,
        done: bool,
    },
    /// Cancel open work on the card (and open rows on any linked chat).
    Cancel,
    /// Unlink the card from its conversation, leaving both copies intact.
    Unlink,
    /// Restore a chat link cleared by Unlink (the Undo toast).
    Relink {
        chat: String,
    },
    /// Into `to`, just above `before` (a card there), or at its end.
    Place {
        to: Lane,
        before: Option<String>,
    },
    /// Set or clear when the card is due (unix ms). Pulse reminders read it.
    Due {
        due_at: Option<u64>,
    },
}

/// What Work puts in the chat box, and the board after the card moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    pub prompt: String,
    pub page: Page,
}

/// What Resume started: the resume block sent once in the card's chat, or an
/// unattended run on the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    /// The chat to open: the card's own, else the new one passed in. Empty
    /// for a run that resumed in the background.
    pub conversation_id: String,
    /// The resume block, which the page sends in that chat once.
    pub prompt: String,
    /// It resumed as an unattended run on its card: no chat opens.
    pub background: bool,
    pub page: Page,
}

fn step_status(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Planned => "planned",
        StepStatus::Doing => "doing",
        StepStatus::Done => "done",
        StepStatus::Skipped => "skipped",
        StepStatus::Failed => "failed",
    }
}

fn kind_label(kind: WorkKind) -> Option<&'static str> {
    match kind {
        WorkKind::Task => None,
        WorkKind::Automation => Some("Automation"),
        WorkKind::Background => Some("Background"),
        WorkKind::Episode => Some("Episode"),
        WorkKind::Flow => Some("Flow"),
    }
}

/// The checkpoint's next step, else the step being done, else the first step
/// not started. Done and archived cards have none (the cabin's rule).
fn left_off(card: &BoardCard) -> Option<String> {
    if matches!(card.status, BoardStatus::Done | BoardStatus::Dismissed) {
        return None;
    }
    if let Some(next) = card
        .checkpoint
        .as_ref()
        .map(|c| c.next.trim())
        .filter(|n| !n.is_empty())
    {
        return Some(next.to_string());
    }
    let step = |want: StepStatus| card.steps.iter().find(|s| s.status == want);
    step(StepStatus::Doing)
        .or_else(|| step(StepStatus::Planned))
        .map(|s| s.text.trim().to_string())
        .filter(|t| !t.is_empty())
}

pub(crate) fn can_resume(card: &BoardCard) -> bool {
    card.status == BoardStatus::Blocked
        && (card.run || card.checkpoint.as_ref().is_some_and(|c| !c.is_empty()))
}

/// Steps done or skipped over all steps; without steps, the column's place.
fn progress(card: &BoardCard) -> [u32; 2] {
    if card.steps.is_empty() {
        return match card.status.column() {
            Some(KanbanColumn::Done) => [4, 4],
            Some(KanbanColumn::Blocked) => [2, 4],
            Some(KanbanColumn::Doing) => [2, 4],
            Some(KanbanColumn::Todo) | Some(KanbanColumn::FollowUp) | None => [0, 4],
        };
    }
    let total = card.steps.len() as u32;
    if card.status == BoardStatus::Done {
        return [total, total];
    }
    let filled = card
        .steps
        .iter()
        .filter(|s| matches!(s.status, StepStatus::Done | StepStatus::Skipped))
        .count() as u32;
    [filled, total]
}

fn card(c: &BoardCard, all: &[BoardCard], outcomes: &crate::mission::Outcomes) -> Card {
    Card {
        id: c.id.clone(),
        title: c.title.clone(),
        detail: c.detail.clone(),
        notes: c.notes.clone(),
        priority: c.priority.clone(),
        fresh: c.fresh,
        report: c.report.clone(),
        result: c.result.clone(),
        owner: match c.origin {
            Some(WorkOrigin::Agent) => "Agent",
            Some(WorkOrigin::User) | None => "You",
        },
        kind: kind_label(c.kind),
        left_off: left_off(c),
        steps: c
            .steps
            .iter()
            .map(|s| Step {
                text: s.text.clone(),
                status: step_status(s.status),
                how: (!s.how.is_empty()).then(|| s.how.clone()),
                check: s.gate.as_ref().map(|g| StepCheck {
                    kind: g.kind(),
                    needs_you: g.needs_you(),
                    attempts: s.attempts,
                    verdict: s.proof.last().map(|p| p.verdict),
                }),
            })
            .collect(),
        checkpoint: c
            .checkpoint
            .as_ref()
            .filter(|k| !k.is_empty())
            .map(|k| LeftOff {
                goal: k.goal.clone(),
                next: k.next.clone(),
                blocker: k.blocker.clone(),
                refs: k.refs.clone(),
            }),
        progress: progress(c),
        can_resume: can_resume(c),
        chat: c.thread_id.clone(),
        running: c
            .thread_id
            .as_deref()
            .is_some_and(crate::card_chat::running),
        updated_ms: c.updated_ms.max(c.active_ms),
        archived_ms: c.archived_ms,
        queued: wt::queue_place(all, &c.id).map(wt::queue_label),
        flow: c.flow.as_ref().map(|f| f.line()),
        user_steps: c.user_steps,
        steps_text: wt::steps_text(c),
        due_at: c.due_at,
        mission: crate::mission::project(c, outcomes),
        workflow: c.workflow.as_ref().map(|w| WorkflowFace {
            name: w.name.clone(),
            retry_max: w.retry_max.max(1),
            reset: nyx_core::workflow::reset_line(c),
        }),
    }
}

/// The shell's sweep notices, one per config folder, until Undo or Dismiss.
fn swept_notes() -> &'static Mutex<HashMap<PathBuf, Swept>> {
    static NOTES: std::sync::OnceLock<Mutex<HashMap<PathBuf, Swept>>> = std::sync::OnceLock::new();
    NOTES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The open notice for `config_dir`, trimmed to cards still archived; none
/// once all of them are back on the board or gone.
fn swept_for(config_dir: &Path, cards: &[BoardCard]) -> Option<Swept> {
    let notes = swept_notes().lock().unwrap_or_else(|e| e.into_inner());
    let note = notes.get(config_dir)?;
    let ids: Vec<String> = note
        .ids
        .iter()
        .filter(|id| {
            cards
                .iter()
                .any(|c| &c.id == *id && c.status == BoardStatus::Dismissed)
        })
        .cloned()
        .collect();
    (!ids.is_empty()).then(|| Swept {
        ids,
        ..note.clone()
    })
}

/// The notice line for a sweep, as the cabin's bell words it.
pub fn sweep_text(report: &nyx_core::SweepReport) -> Option<String> {
    let done = report.archived_done.len();
    let idle = report.archived_idle.len();
    let plural = |n: usize| if n == 1 { "card" } else { "cards" };
    match (done, idle) {
        (0, 0) => None,
        (d, 0) => Some(format!("Archived {d} finished {}", plural(d))),
        (0, i) => Some(format!("Archived {i} {} idle for 30 days", plural(i))),
        (d, i) => Some(format!(
            "Archived {} {}: {d} finished, {i} idle for 30 days",
            d + i,
            plural(d + i)
        )),
    }
}

/// True while the cabin is open: its scheduler beat is fresh. The cabin runs
/// the sweep then, so the shell leaves it.
pub(crate) fn cabin_open(config_dir: &Path, now: u64) -> bool {
    read_lease(config_dir).is_some_and(|l| l.owner == LeaseOwner::Cabin && lease_fresh(&l, now))
}

/// One look of the shell's sweep timer. While the cabin is open it does
/// nothing. Otherwise it runs the shared tidy: at once when `first` (the
/// shell just started), else only when no app swept in six hours. What it
/// archived becomes the page's notice with Undo. Local only; no model.
pub fn sweep_tick(config_dir: &Path, now: u64, first: bool) -> Result<Option<TidyRun>, String> {
    if cabin_open(config_dir, now) {
        return Ok(None);
    }
    let every = if first { 0 } else { SWEEP_EVERY_MS };
    // The shell runs no turns that hold a card open for 30 days; a live run
    // updates its card, so nothing live is idle long enough to be archived.
    let run = sweep_board(&path(config_dir), &work_dir(config_dir), now, &[], every)?;
    if let Some(r) = run.as_ref().map(|r| &r.report) {
        if let Some(text) = sweep_text(r) {
            let ids = r
                .archived_done
                .iter()
                .chain(&r.archived_idle)
                .cloned()
                .collect();
            swept_notes()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(config_dir.to_path_buf(), Swept { text, ids, at: now });
        }
    }
    Ok(run)
}

/// How often the shell's sweep timer looks. The sweep itself runs only when
/// six hours passed since either app swept.
const SWEEP_LOOK: Duration = Duration::from_secs(10 * 60);

/// The shell's sweep timer: once at start, then a look every ten minutes.
pub fn start_sweeper(config_dir: PathBuf) {
    std::thread::spawn(move || {
        let mut first = true;
        loop {
            if sweep_tick(&config_dir, nyx_core::now_ms(), first).is_ok() {
                first = false;
            }
            std::thread::sleep(SWEEP_LOOK);
        }
    });
}

/// Undo on the sweep notice: the cards it archived go back to Todo.
pub fn undo_sweep(config_dir: &Path) -> Result<Page, String> {
    let note = swept_notes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(config_dir);
    let now = nyx_core::now_ms();
    let ((), page) = change(config_dir, |cards| {
        for id in note.iter().flat_map(|n| &n.ids) {
            nyx_core::restore_work_card(cards, id, now);
        }
        Ok(())
    })?;
    Ok(page)
}

/// Dismiss on the sweep notice: the cards stay archived.
pub fn dismiss_sweep(config_dir: &Path) -> Result<Page, String> {
    swept_notes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(config_dir);
    load(config_dir)
}

/// The bulk delete: every archived card archived at least `days` ago (0: all
/// archived cards), with their logs. Cards on the board are never touched.
/// The UI asks first with the count.
pub fn delete_archived(config_dir: &Path, days: u32) -> Result<Page, String> {
    if days > 3650 {
        return Err("Pick all, 30 days or 90 days.".into());
    }
    let path = path(config_dir);
    let (_, cards) = delete_archived_board(
        &path,
        &work_dir(config_dir),
        u64::from(days) * DAY_MS,
        nyx_core::now_ms(),
    )?;
    Ok(page(config_dir, &cards, board_stamp(&path)))
}

pub fn tidy(config_dir: &Path) -> Tidy {
    Tidy {
        auto_archive_days: (IDLE_ARCHIVE_MS / DAY_MS) as u32,
        auto_delete_days: read_tidy(&path(config_dir)).auto_delete_days,
    }
}

/// Settings: auto-delete archived cards after 30 or 90 days, or Off (0).
pub fn set_auto_delete(config_dir: &Path, days: u32) -> Result<Tidy, String> {
    set_auto_delete_days(&path(config_dir), days)?;
    Ok(tidy(config_dir))
}

fn page(config_dir: &Path, cards: &[BoardCard], stamp: u64) -> Page {
    let outcomes = crate::mission::Outcomes::new(config_dir);
    let columns = Lane::ALL
        .iter()
        .map(|&lane| {
            let col = lane.column();
            let mut here = in_column(cards, col);
            if lane == Lane::FollowUp {
                here.sort_by_key(|&i| std::cmp::Reverse(cards[i].updated_ms));
            }
            Column {
                lane,
                label: col.label().to_string(),
                cards: here
                    .into_iter()
                    .map(|i| card(&cards[i], cards, &outcomes))
                    .collect(),
            }
        })
        .collect();
    let mut archived: Vec<&BoardCard> = cards
        .iter()
        .filter(|c| c.status == BoardStatus::Dismissed)
        .collect();
    archived.sort_by_key(|c| std::cmp::Reverse(c.archived_ms));
    Page {
        columns,
        archived: archived
            .into_iter()
            .map(|c| card(c, cards, &outcomes))
            .collect(),
        stamp,
        swept: swept_for(config_dir, cards),
        queue_note: (crate::card_chat::any_queued(cards)
            && !cabin_open(config_dir, nyx_core::now_ms()))
        .then(crate::card_chat::queue_wait)
        .flatten(),
        added: None,
    }
}

fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

pub fn load(config_dir: &Path) -> Result<Page, String> {
    let path = path(config_dir);
    let cards = read_board(&path)?;
    Ok(page(config_dir, &cards, board_stamp(&path)))
}

/// Formatted active-card pin for `conversation_id` so the harness volatile tail
/// keeps the card title, acceptance line, and current step across compactions and off-goal asks.
pub fn active_card_pin(config_dir: &Path, conversation_id: &str) -> Option<String> {
    if conversation_id.trim().is_empty() {
        return None;
    }
    let board_path = path(config_dir);
    if !board_path.exists() {
        return None;
    }
    let cards = read_board(&board_path).ok()?;
    nyx_core::active_card_for_thread(&cards, conversation_id).map(nyx_core::card_pin_block)
}

/// The file's mtime, so the view reloads only after a save.
pub fn stamp(config_dir: &Path) -> u64 {
    board_stamp(&path(config_dir))
}

/// The newest [`LOG_LINES`] lines of a card's log, reading at most its last
/// [`LOG_READ_MAX`] bytes.
pub fn log_tail(config_dir: &Path, id: &str) -> Vec<WorkLogEvent> {
    read_work_log_tail(&work_dir(config_dir), id, LOG_READ_MAX, LOG_LINES)
}

/// One read-change-write under the board lock; the page as it is on disk after.
pub(crate) fn change<R>(
    config_dir: &Path,
    edit: impl FnOnce(&mut Vec<BoardCard>) -> Result<R, String>,
) -> Result<(R, Page), String> {
    let path = path(config_dir);
    let (out, cards) = update_board(&path, edit)?;
    Ok((out, page(config_dir, &cards, board_stamp(&path))))
}

/// Adds a card to the end of Todo, as the cabin's New card does.
pub fn add(config_dir: &Path, title: &str, detail: &str) -> Result<Page, String> {
    add_by(config_dir, title, detail, RunOrigin::Window)
}

/// [`add`], with the words from `by`: a paired browser's card is marked as
/// its words before it is saved ([`nyx_agent::web_origin`]).
pub fn add_by(config_dir: &Path, title: &str, detail: &str, by: RunOrigin) -> Result<Page, String> {
    if title.trim().is_empty() {
        return Err("Type a title first.".into());
    }
    let (id, page) = change(config_dir, |cards| {
        let mut new = BoardCard::new(&clip(title, TITLE_MAX), &clip(detail, DETAIL_MAX), "");
        new.status = BoardStatus::Todo;
        new.rank = end_rank(cards, KanbanColumn::Todo);
        if by == RunOrigin::Browser {
            web_origin::mark_card(config_dir, &new.id, &[CardPart::Words])?;
        }
        let id = new.id.clone();
        cards.push(new);
        Ok(id)
    })?;
    Ok(Page {
        added: Some(id),
        ..page
    })
}

/// A run in `chat` that goes on card `id`'s words, and on those of every card
/// linked to the chat (Say sends their changed notes and reports along): a
/// paired browser's run when a browser wrote any of them, or the automation
/// one of them belongs to, and no person saved them here since, in that chat
/// from now on, so it gets no desktop. Called under the board lock, with the
/// cards the run starts from.
pub(crate) fn start_card_run(
    config_dir: &Path,
    cards: &[BoardCard],
    id: &str,
    chat: &str,
) -> Result<(), String> {
    let browsers = |c: &BoardCard| {
        web_origin::card_origin(config_dir, &c.id) == RunOrigin::Browser
            || c.automation.as_deref().is_some_and(|job| {
                crate::automations::card_job_origin(config_dir, job) == RunOrigin::Browser
            })
    };
    let web = cards
        .iter()
        .filter(|c| c.id == id || c.thread_id.as_deref() == Some(chat))
        .any(browsers);
    let origin = if web {
        RunOrigin::Browser
    } else {
        RunOrigin::Window
    };
    web_origin::start_run(config_dir, chat, origin)
}

/// A person's save here of `part` of card `id`, which a browser wrote, also
/// replaces what went with it that the window can't edit: the goal with the
/// words (it becomes the title, as a new checkpoint's does), and the next
/// step with the steps (it becomes the first open one).
fn replace_left_off(cards: &mut [BoardCard], id: &str, part: CardPart) {
    let Some(c) = cards.iter_mut().find(|c| c.id == id) else {
        return;
    };
    let (title, next) = (c.title.clone(), nyx_core::work_run::next_step(&c.steps));
    let Some(cp) = c.checkpoint.as_mut() else {
        return;
    };
    match part {
        CardPart::Words => cp.goal = title,
        CardPart::Steps => cp.next = next,
        CardPart::Notes | CardPart::Blocker | CardPart::Report => {}
    }
}

/// The part of a card's words `act` writes, if any.
fn writes(act: &Act) -> Option<CardPart> {
    match act {
        Act::Edit { .. } => Some(CardPart::Words),
        Act::Notes { .. } => Some(CardPart::Notes),
        Act::Steps { .. } => Some(CardPart::Steps),
        Act::Block { .. } => Some(CardPart::Blocker),
        _ => None,
    }
}

fn find(cards: &[BoardCard], id: &str) -> Result<usize, String> {
    cards.iter().position(|c| c.id == id).ok_or(GONE.into())
}

/// Applies `act`; true when it changed the card. A no-op (a drop on the
/// card's own column, a rank past the end) changes nothing and writes nothing.
fn apply(cards: &mut Vec<BoardCard>, id: &str, act: &Act, now: u64) -> Result<bool, String> {
    let i = find(cards, id)?;
    let changed = match act {
        Act::Edit { title, detail } => {
            let (title, detail) = (clip(title, TITLE_MAX), clip(detail, DETAIL_MAX));
            let c = &mut cards[i];
            let changed = c.title != title || c.detail != detail;
            c.title = title;
            c.detail = detail;
            changed
        }
        Act::Notes { notes } => {
            let notes = nyx_core::clean_card_notes(notes);
            let changed = cards[i].notes != notes;
            cards[i].notes = notes;
            changed
        }
        Act::Move { to } => {
            let column = to.column();
            cards[i].status.column() != Some(column) && wt::place_card(cards, id, column, None, now)
        }
        Act::Place { to, before } => wt::place_card(cards, id, to.column(), before.as_deref(), now),
        Act::Queue => wt::queue_card(cards, id, now)?,
        Act::Unqueue => wt::unqueue_card(cards, id),
        Act::Priority { priority } => wt::set_priority(cards, id, priority)?,
        Act::Block { reason } => wt::block_card(cards, id, reason, now)?,
        Act::Unblock => wt::unblock_card(cards, id, now),
        Act::Steps { text } => wt::edit_steps(&mut cards[i], text, now),
        Act::ToggleStep { index, done } => wt::toggle_step(&mut cards[i], *index, *done, now)?,
        Act::Cancel => {
            let mut changed = wt::cancel_open_steps(&mut cards[i], now);
            if wt::unqueue_card(cards, id) {
                changed = true;
            }
            let c = &mut cards[i];
            if c.run {
                c.run = false;
                changed = true;
            }
            if c.status == BoardStatus::InProgress {
                c.status = BoardStatus::Todo;
                changed = true;
            }
            changed
        }
        Act::Unlink => {
            let c = &mut cards[i];
            let had = c.thread_id.is_some() || c.run;
            c.thread_id = None;
            c.run = false;
            had
        }
        Act::Relink { chat } => {
            let chat = chat.trim();
            if chat.is_empty() {
                false
            } else {
                let c = &mut cards[i];
                let changed = c.thread_id.as_deref() != Some(chat);
                c.thread_id = Some(chat.to_string());
                changed
            }
        }
        Act::Due { due_at } => {
            let changed = cards[i].due_at != *due_at;
            cards[i].due_at = *due_at;
            changed
        }
        Act::Rank { up } => match cards[i].status.column() {
            Some(column) => {
                let order = in_column(cards, column);
                let at = order.iter().position(|&j| j == i).unwrap_or(0);
                let other = if *up {
                    at.checked_sub(1)
                } else {
                    Some(at + 1).filter(|&n| n < order.len())
                };
                match other {
                    Some(other) => {
                        // Number the column 1..n in its order, then swap the two.
                        for (n, &j) in order.iter().enumerate() {
                            cards[j].rank = n as i64 + 1;
                        }
                        let (a, b) = (order[at], order[other]);
                        let ra = cards[a].rank;
                        cards[a].rank = cards[b].rank;
                        cards[b].rank = ra;
                        true
                    }
                    None => false,
                }
            }
            None => false,
        },
        Act::HandBack => {
            let c = &mut cards[i];
            if can_resume(c) || c.origin == Some(WorkOrigin::Agent) {
                c.origin = Some(WorkOrigin::User);
                c.status = BoardStatus::Todo;
                true
            } else {
                false
            }
        }
        Act::Archive => nyx_core::archive_work_card(cards, id, now),
        Act::Restore => nyx_core::restore_work_card(cards, id, now),
        Act::Delete => nyx_core::delete_work_card(cards, id),
    };
    // A change you made is yours, so the sweep leaves the card.
    let yours = matches!(
        act,
        Act::Edit { .. }
            | Act::Notes { .. }
            | Act::Move { .. }
            | Act::Rank { .. }
            | Act::HandBack
            | Act::Place { .. }
            | Act::Priority { .. }
            | Act::Block { .. }
            | Act::Unblock
            | Act::Steps { .. }
            | Act::ToggleStep { .. }
            | Act::Cancel
            | Act::Unlink
            | Act::Relink { .. }
            | Act::Due { .. }
    );
    if changed && yours {
        nyx_core::mark_touched(cards, id, now);
    }
    Ok(changed)
}

pub fn act(config_dir: &Path, id: &str, act: Act) -> Result<Page, String> {
    act_by(config_dir, id, act, RunOrigin::Window)
}

/// [`act`], by `by`. A paired browser's write of a card's words marks that
/// part before it is saved. A person's save of a part here (Unblock clears
/// what it waits on) takes off the mark it saw, so a browser's write that
/// lands after it keeps its mark ([`nyx_agent::web_origin::card_saved_here`]),
/// and replaces what a browser wrote with it ([`replace_left_off`]).
pub fn act_by(config_dir: &Path, id: &str, act: Act, by: RunOrigin) -> Result<Page, String> {
    if let Act::Edit { title, .. } = &act {
        if title.trim().is_empty() {
            return Err("A card needs a title.".into());
        }
    }
    let saves = match by {
        RunOrigin::Browser => None,
        RunOrigin::Window => {
            writes(&act).or(matches!(act, Act::Unblock).then_some(CardPart::Blocker))
        }
    };
    let now = nyx_core::now_ms();
    let ((changed, seen, pre_thread, post_thread), page) = change(config_dir, |cards| {
        let pre_thread = cards
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.thread_id.clone());
        let seen = saves.and_then(|part| web_origin::card_seen(config_dir, id, part));
        let changed = apply(cards, id, &act, now)?;
        if let (Some(part), Some(_)) = (saves, seen) {
            replace_left_off(cards, id, part);
        }
        if let (RunOrigin::Browser, Some(part), true) = (by, writes(&act), changed) {
            web_origin::mark_card(config_dir, id, &[part])?;
        }
        let post_thread = cards
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.thread_id.clone());
        Ok((changed, seen, pre_thread, post_thread))
    })?;
    if let Some(part) = saves {
        // A mark that can't be taken off leaves the card a browser's: the safe side.
        let _ = web_origin::card_saved_here(config_dir, id, part, seen);
    }
    match &act {
        Act::ToggleStep { index, done } if changed => {
            if let Some(conv) = post_thread.as_deref() {
                let status = if *done { "completed" } else { "pending" };
                let _ = nyx_agent::set_todo_status(conv, *index, status);
            }
        }
        Act::Cancel => {
            if let Some(conv) = pre_thread.as_deref() {
                nyx_agent::cancel_session(conv);
                let _ = nyx_agent::cancel_open_todos(conv);
            }
        }
        Act::Archive | Act::Delete => {
            if let Some(conv) = pre_thread.as_deref() {
                let _ = nyx_agent::cancel_open_todos(conv);
            }
        }
        _ => {}
    }
    if changed && matches!(act, Act::Delete) {
        remove_work_log(&work_dir(config_dir), id);
    }
    Ok(page)
}

/// Like [`work`], optionally binding the card to `conversation_id` so the run's
/// todos mirror onto the card automatically.
pub fn work_in(config_dir: &Path, id: &str, conversation_id: Option<&str>) -> Result<Work, String> {
    let now = nyx_core::now_ms();
    let bind = conversation_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let session_rows = bind
        .as_deref()
        .map(nyx_agent::todos_for)
        .unwrap_or_default();
    let ((prompt, card_snapshot), page) = change(config_dir, |cards| {
        let i = find(cards, id)?;
        // Agent: do this → Now. A card in Done or Blocked still opens its chat.
        if wt::assign_now(cards, id).is_ok() {
            nyx_core::mark_touched(cards, id, now);
        }
        let prompt = nyx_core::card_work_prompt(&cards[i]);
        let to_doing = cards[i].status != BoardStatus::Done
            && cards[i].automation.is_none()
            && cards[i].status.column() != Some(KanbanColumn::Doing);
        let rank = end_rank(cards, KanbanColumn::Doing);
        let c = &mut cards[i];
        if let Some(ref conv) = bind {
            if c.thread_id.is_none() {
                c.thread_id = Some(conv.clone());
            }
        }
        if !session_rows.is_empty() && c.thread_id.as_deref() == bind.as_deref() {
            let pairs: Vec<(String, String, Option<String>)> = session_rows
                .iter()
                .map(|t| (t.content.clone(), t.status.clone(), t.how.clone()))
                .collect();
            nyx_core::work_run::mirror_todo_rows(c, &pairs, now);
        }
        if to_doing {
            c.status = BoardStatus::InProgress;
            c.rank = rank;
        }
        c.fresh = false;
        Ok((prompt, c.clone()))
    })?;
    if session_rows.is_empty() && !card_snapshot.steps.is_empty() {
        if let Some(ref conv) = bind {
            if card_snapshot.thread_id.as_deref() == Some(conv.as_str()) {
                nyx_agent::seed_session_from_card(conv, &card_snapshot);
            }
        }
    }
    Ok(Work { prompt, page })
}

/// Mirror a session's todo list onto every non-dismissed board card linked to
/// `conversation_id`. Returns true if any card changed.
/// Prefer plan-linked cards (`plan_id`) so one conversation's plans stay separate.
pub fn sync_session_todos(
    config_dir: &Path,
    conversation_id: &str,
    todos: &[(String, String, Option<String>)],
) -> Result<bool, String> {
    let conv = conversation_id.trim();
    if conv.is_empty() {
        return Ok(false);
    }
    let now = nyx_core::now_ms();
    let (changed, _) = change(config_dir, |cards| {
        let mut any = false;
        for c in cards.iter_mut().filter(|c| {
            c.status != BoardStatus::Dismissed
                && c.thread_id.as_deref() == Some(conv)
                && c.plan_id.is_none()
        }) {
            if nyx_core::work_run::mirror_todo_rows(c, todos, now) {
                any = true;
            }
        }
        Ok(any)
    })?;
    Ok(changed)
}

/// Mirror rows onto the board card that already holds `plan_id`.
pub fn sync_plan_card(
    config_dir: &Path,
    plan_id: &str,
    todos: &[(String, String, Option<String>)],
) -> Result<bool, String> {
    let plan_id = plan_id.trim();
    if plan_id.is_empty() {
        return Ok(false);
    }
    let now = nyx_core::now_ms();
    let (changed, _) = change(config_dir, |cards| {
        let mut any = false;
        for c in cards
            .iter_mut()
            .filter(|c| c.status != BoardStatus::Dismissed && c.plan_id.as_deref() == Some(plan_id))
        {
            if !c.touched && nyx_core::work_run::mirror_todo_rows(c, todos, now) {
                any = true;
            }
        }
        Ok(any)
    })?;
    Ok(changed)
}

/// Upsert a Nyx/legacy run plan onto Workboards, matched only by `plan_id`.
pub fn upsert_run_plan(
    config_dir: &Path,
    plan: &nyx_core::wire::PlanMeta,
    todos: &[(String, String, Option<String>)],
) -> Result<Option<String>, String> {
    use nyx_core::wire::{PlanState, PlanTrigger};
    use nyx_core::{BoardStatus, KanbanColumn, WorkKind, WorkOrigin};

    if plan.plan_id.trim().is_empty() || todos.is_empty() {
        return Ok(plan.board_card_id.clone());
    }
    // Scratch chats stay ephemeral.
    if plan.conversation_id.starts_with("scratch-") {
        return Ok(None);
    }
    let now = nyx_core::now_ms();
    let title = {
        let head = todos
            .first()
            .map(|(c, _, _)| c.as_str())
            .unwrap_or("Agent plan");
        clip(head, TITLE_MAX)
    };
    let kind = match plan.trigger {
        Some(PlanTrigger::Routine) => WorkKind::Automation,
        Some(PlanTrigger::Workflow) => WorkKind::Flow,
        _ => WorkKind::Background,
    };
    let waiting = matches!(plan.state, PlanState::Waiting);
    let finished = matches!(
        plan.state,
        PlanState::Completed | PlanState::Dismissed | PlanState::Retired
    );
    let stopped = matches!(plan.state, PlanState::Stopped);
    let follow_up = matches!(
        plan.trigger,
        Some(PlanTrigger::FollowUp | PlanTrigger::Routine | PlanTrigger::Proactive)
    ) && finished;
    let (col, status) = if follow_up {
        (KanbanColumn::FollowUp, BoardStatus::FollowUp)
    } else if finished {
        (KanbanColumn::Done, BoardStatus::Done)
    } else if waiting || stopped {
        (KanbanColumn::Blocked, BoardStatus::Blocked)
    } else if todos.iter().any(|(_, s, _)| s == "in_progress")
        || matches!(plan.state, PlanState::Active)
    {
        (KanbanColumn::Doing, BoardStatus::InProgress)
    } else {
        (KanbanColumn::Todo, BoardStatus::Todo)
    };

    let (card_id, _) = change(config_dir, |cards| {
        // Never recreate a card the user archived/deleted for this plan.
        if cards.iter().any(|c| {
            c.plan_id.as_deref() == Some(plan.plan_id.as_str())
                && c.status == BoardStatus::Dismissed
        }) {
            return Ok(None);
        }
        if let Some(existing) = cards.iter_mut().find(|c| {
            c.plan_id.as_deref() == Some(plan.plan_id.as_str())
                && c.status != BoardStatus::Dismissed
        }) {
            if !existing.touched {
                nyx_core::work_run::mirror_todo_rows(existing, todos, now);
                existing.status = status;
                existing.kind = kind;
                existing.active_ms = now;
                existing.updated_ms = now;
                if waiting || stopped {
                    let mut checkpoint = existing.checkpoint.clone().unwrap_or_default();
                    checkpoint.blocker = if waiting {
                        "Waiting on you".into()
                    } else {
                        "Plan stopped".into()
                    };
                    existing.checkpoint = Some(checkpoint);
                }
            }
            return Ok(Some(existing.id.clone()));
        }
        let mut new = BoardCard::new(&title, "", "");
        new.origin = Some(WorkOrigin::Agent);
        new.kind = kind;
        new.touched = false;
        new.fresh = false;
        new.queued_ms = 0;
        new.created_ms = now;
        new.active_ms = now;
        new.updated_ms = now;
        new.thread_id = Some(plan.conversation_id.clone());
        new.result_chat = Some(plan.conversation_id.clone());
        new.plan_id = Some(plan.plan_id.clone());
        new.status = status;
        new.rank = end_rank(cards, col);
        if waiting || stopped {
            new.checkpoint = Some(nyx_core::Checkpoint {
                blocker: if waiting {
                    "Waiting on you".into()
                } else {
                    "Plan stopped".into()
                },
                ..Default::default()
            });
        }
        nyx_core::work_run::mirror_todo_rows(&mut new, todos, now);
        let id = new.id.clone();
        cards.push(new);
        Ok(Some(id))
    })?;
    Ok(card_id)
}

/// Create (or refresh) a Workboard card linked to `conversation_id` from its to-do list.
pub fn add_from_session(
    config_dir: &Path,
    conversation_id: &str,
    title: Option<&str>,
) -> Result<Page, String> {
    let conv = conversation_id.trim();
    if conv.is_empty() {
        return Err("Conversation id is required.".into());
    }
    let todos = nyx_agent::todos_for(conv);
    if todos.is_empty() {
        return Err("This session has no to-dos to add yet.".into());
    }
    let session_title = nyx_agent::load_session(conv)
        .ok()
        .map(|info| info.title)
        .filter(|t| !t.trim().is_empty());
    let chosen_title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or(session_title)
        .unwrap_or_else(|| todos[0].content.clone());
    let card_title = clip(&chosen_title, TITLE_MAX);
    let pairs: Vec<(String, String, Option<String>)> = todos
        .iter()
        .map(|t| (t.content.clone(), t.status.clone(), t.how.clone()))
        .collect();
    let in_progress = todos.iter().any(|t| t.status == "in_progress");
    let all_done = todos
        .iter()
        .all(|t| matches!(t.status.as_str(), "completed" | "cancelled"));
    let now = nyx_core::now_ms();
    let (_, page) = change(config_dir, |cards| {
        if let Some(existing) = cards
            .iter_mut()
            .find(|c| c.status != BoardStatus::Dismissed && c.thread_id.as_deref() == Some(conv))
        {
            nyx_core::work_run::mirror_todo_rows(existing, &pairs, now);
            existing.touched = true;
            return Ok(());
        }
        let (target_col, target_status) = if all_done {
            (KanbanColumn::Done, BoardStatus::Done)
        } else if in_progress {
            (KanbanColumn::Doing, BoardStatus::InProgress)
        } else {
            (KanbanColumn::Todo, BoardStatus::Todo)
        };
        let mut new = BoardCard::new(&card_title, "", "");
        new.origin = Some(WorkOrigin::User);
        new.touched = true;
        new.created_ms = now;
        new.active_ms = now;
        new.thread_id = Some(conv.to_string());
        new.status = target_status;
        new.rank = end_rank(cards, target_col);
        nyx_core::work_run::mirror_todo_rows(&mut new, &pairs, now);
        cards.push(new);
        Ok(())
    })?;
    Ok(page)
}

#[tauri::command]
pub(crate) async fn workboard_add_from_session(
    state: tauri::State<'_, crate::ShellState>,
    conversation_id: String,
    title: Option<String>,
) -> Result<Page, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || add_from_session(&dir, &conversation_id, title.as_deref())).await?
}

#[tauri::command]
pub(crate) async fn session_toggle_todo(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    conversation_id: String,
    index: usize,
    done: bool,
) -> Result<Vec<nyx_agent::TodoItem>, String> {
    use tauri::Emitter as _;
    let dir = state.config_dir.clone();
    let conv = conversation_id.clone();
    let rows = crate::off_main(move || {
        let status = if done { "completed" } else { "pending" };
        let rows = nyx_agent::set_todo_status(&conv, index, status)?;
        let pairs: Vec<(String, String, Option<String>)> = rows
            .iter()
            .map(|t| (t.content.clone(), t.status.clone(), t.how.clone()))
            .collect();
        let _ = sync_session_todos(&dir, &conv, &pairs);
        Ok::<_, String>(rows)
    })
    .await??;
    let wire: Vec<nyx_core::wire::TodoWire> = rows
        .iter()
        .map(|t| nyx_core::wire::TodoWire {
            id: t.id.clone(),
            content: t.content.clone(),
            status: t.status.clone(),
            how: t.how.clone(),
            source: t.source.clone(),
            order: t.order.clone(),
            worker: t.worker.clone(),
            model: t.model.clone(),
            rung: t.rung,
            findings: t.findings.clone(),
            decisions: t.decisions.clone(),
            verification: t
                .verification
                .as_ref()
                .map(|v| nyx_core::wire::TodoVerification {
                    checks: v.checks.clone(),
                    verdict: v.verdict.clone(),
                }),
        })
        .collect();
    let plan = nyx_agent::chat_plan_for(&conversation_id)
        .map(|p| p.meta)
        .unwrap_or_else(|| {
            nyx_core::wire::PlanMeta::new(
                &conversation_id,
                "toggle",
                nyx_core::wire::PlanOrigin::User,
                Some(nyx_core::wire::PlanTrigger::Composer),
            )
        });
    let event = crate::agent::UiEvent::Todos {
        todos: wire,
        plan,
    };
    let _ = app.emit(
        crate::CHAT_EVENT,
        crate::ChatEvent::new(&conversation_id, &event),
    );
    Ok(rows)
}

/// Persist Mark done for one plan. Idempotent; unknown plan ids leave the
/// current plan unchanged.
#[tauri::command]
pub(crate) async fn session_mark_plan_done(
    state: tauri::State<'_, crate::ShellState>,
    conversation_id: String,
    plan_id: String,
) -> Result<nyx_core::wire::PlanMeta, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || {
        let meta = nyx_agent::mark_plan_done(&conversation_id, &plan_id)?;
        if let Some(card_id) = meta.board_card_id.as_deref() {
            let _ = change(&dir, |cards| {
                if let Some(card) = cards
                    .iter_mut()
                    .find(|c| c.plan_id.as_deref() == Some(meta.plan_id.as_str()) || c.id == card_id)
                {
                    if !card.touched {
                        card.status = BoardStatus::Done;
                        card.active_ms = nyx_core::now_ms();
                    }
                }
                Ok(())
            });
        }
        Ok(meta)
    })
    .await?
}

pub fn work(config_dir: &Path, id: &str) -> Result<Work, String> {
    work_in(config_dir, id, None)
}

/// Start a playbook on the card: the card links it, then it starts as Work
/// (Now) does. The agent picks its playbook from the work itself, so the
/// first message is the card's own and nothing more.
pub fn start_playbook(
    config_dir: &Path,
    id: &str,
    playbook: &str,
    name: &str,
) -> Result<Work, String> {
    if playbook.trim().is_empty() {
        return Err("Pick a playbook.".into());
    }
    let flow = wt::CardFlow::new(wt::FlowKind::Playbook, playbook, name);
    change(config_dir, |cards| {
        find(cards, id)?;
        wt::assign_now(cards, id)?;
        wt::link_flow(cards, id, flow);
        Ok(())
    })?;
    work(config_dir, id)
}

/// Home's Playbooks row: a new card named for the playbook, linked to it and
/// started as Work, like Start a flow on a card. The prompt goes to the chat
/// box, so nothing runs until it is sent.
pub fn start_playbook_card(
    config_dir: &Path,
    playbook: &str,
    name: &str,
    summary: &str,
) -> Result<Work, String> {
    if name.trim().is_empty() {
        return Err("Pick a playbook.".into());
    }
    let (id, _) = change(config_dir, |cards| {
        let mut new = BoardCard::new(&clip(name, TITLE_MAX), &clip(summary, DETAIL_MAX), "");
        new.status = BoardStatus::Todo;
        new.rank = end_rank(cards, KanbanColumn::Todo);
        let id = new.id.clone();
        cards.push(new);
        Ok(id)
    })?;
    start_playbook(config_dir, &id, playbook, name)
}

/// Make it recurring: a new automation from the card's title on one of
/// [`wt::RECUR_CHOICES`], which then owns the card. Its runs report here.
/// `by` is who asked. The job's words are the title's, so they are a
/// browser's when `by` is one or a browser wrote the title (read under the
/// board lock with it), and the job is marked before it is saved.
pub fn make_recurring(
    config_dir: &Path,
    id: &str,
    choice: usize,
    clock: nyx_core::LocalClock,
    by: crate::automations::RunOrigin,
) -> Result<Page, String> {
    let ((seed, words), _) = update_board(&path(config_dir), |cards| {
        let c = cards.iter().find(|c| c.id == id).ok_or(GONE)?;
        if c.automation.is_some() {
            return Err("An automation already owns this card.".into());
        }
        let seed = wt::recurring_seed(choice, c).ok_or("Pick a schedule.")?;
        Ok((
            seed,
            web_origin::card_part_origin(config_dir, id, CardPart::Words),
        ))
    })?;
    let list = crate::automations::add_by(config_dir, &seed, clock, by.and(words))?;
    let added = list.last().ok_or("The automation was not saved.")?;
    let (auto_id, name) = (added.id.clone(), added.name.clone());
    let owned = change(config_dir, |cards| {
        let idx = find(cards, id)?;
        if cards[idx].automation.is_some() {
            return Err("An automation already owns this card.".into());
        }
        wt::own_by_automation(cards, id, &auto_id, &name);
        Ok(())
    });
    if owned.is_err() {
        // The card went meanwhile: no automation left behind for it.
        let _ = crate::automations::remove(config_dir, &auto_id);
    }
    Ok(owned?.1)
}

/// Resume a paused or interrupted run in its chat (KB-03). The card goes back
/// to Doing as a run on that chat, and the page sends the card's resume block
/// there once, as the resume turn's input (at most 1,200 bytes, from the
/// checkpoint and steps only); when the turn ends the card settles, as a
/// queued card's does. The card's own chat continues; a card with no chat of
/// this app starts the new one passed in with only the block. The run records
/// `mode` as it started in, never looser than before, and this app as its host,
/// so a restart under it interrupts it. An automation's or a background run's
/// card resumes unattended instead (`run_resume`).
pub fn resume(
    config_dir: &Path,
    id: &str,
    new_conversation: &str,
    mode: nyx_core::wire::PermissionMode,
) -> Result<Resume, String> {
    use nyx_core::work_run as wr;
    let now = nyx_core::now_ms();
    let ((conversation_id, prompt, same, attempt, kept, card_snapshot), page) =
        change(config_dir, |cards| {
            let i = find(cards, id)?;
            if !can_resume(&cards[i]) {
                return Err("Only a paused or interrupted run can resume.".into());
            }
            let own = cards[i]
                .thread_id
                .as_deref()
                .map(str::trim)
                .filter(|t| crate::card_chat::ours(t))
                .map(str::to_string);
            let conversation = match &own {
                Some(chat) => chat.clone(),
                None if crate::card_chat::ours(new_conversation.trim()) => {
                    new_conversation.trim().to_string()
                }
                None => return Err("That chat isn't one of this app's chats.".into()),
            };
            // A card a browser wrote resumes in its chat as a browser's run.
            start_card_run(config_dir, cards, id, &conversation)?;
            // The block names the cut, so it is built before the resume clears it.
            let session = cards[i]
                .checkpoint
                .as_ref()
                .map(|cp| cp.session.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| conversation.clone());
            let open = nyx_agent::harness::desktop_journal::unresolved(config_dir, &session);
            let tools: Vec<String> = open.iter().map(|r| r.tool.clone()).collect();
            let prompt = res::with_uncertain(res::resume_block(&cards[i]), &tools);
            if !tools.is_empty() {
                nyx_agent::harness::desktop_journal::mark_reconciled(config_dir, &session);
            }
            nyx_core::mark_touched(cards, id, now);
            nyx_core::resume_inflight_card(cards, id, &conversation);
            let c = &mut cards[i];
            let kept = res::resume_mode(&c.run_state.mode, mode);
            res::begin_resume(c, now);
            let kind = c.kind;
            wr::begin_run(c, kind, &conversation, "", now);
            res::claim_run(c, res::HOST_SHELL, kept);
            let attempt = c.checkpoint.as_ref().map(|cp| cp.attempt).unwrap_or(1);
            Ok((
                conversation,
                prompt,
                own.is_some(),
                attempt,
                kept,
                c.clone(),
            ))
        })?;
    if !card_snapshot.steps.is_empty() && nyx_agent::todos_for(&conversation_id).is_empty() {
        nyx_agent::seed_session_from_card(&conversation_id, &card_snapshot);
    }
    // Its turn's end settles the card, and that turn runs no looser than kept.
    crate::card_chat::note_card_chat(&conversation_id);
    crate::card_chat::keep_mode(&conversation_id, kept);
    let note = if same {
        "resume: same chat"
    } else {
        "resume: new chat"
    };
    let log = |kind: &str, text: &str| {
        let _ = nyx_core::work_item::append_work_log(&work_dir(config_dir), id, now, kind, text);
    };
    log(wr::LOG_NOTE, note);
    log(wr::LOG_START, &format!("attempt {attempt}"));
    Ok(Resume {
        conversation_id,
        prompt,
        background: false,
        page,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::work_item::append_work_log;
    use nyx_core::{Checkpoint, WorkStep};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-board-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// As the cabin writes it: a run card linked to its chat, a proposed card,
    /// a blocked one, a Follow up from an automation and an archived one.
    const CABIN: &str = r#"[
  {"id":"w-1","title":"Fix the build","detail":"CI is red","status":"in_progress","priority":"high","threadId":"t-1","run":true,"notes":"Start with the lint job","notesSent":42},
  {"id":"w-2","title":"Write release notes","detail":"","status":"proposed","priority":""},
  {"id":"w-3","title":"Wait on review","detail":"","status":"blocked","priority":""},
  {"id":"w-4","title":"Inbox digest","detail":"Two new mails","status":"follow_up","priority":"","automation":"auto-1","report":"Two new mails need a reply.","result":"Two new mails need a reply.","fresh":true,"updatedMs":1800000000000},
  {"id":"w-5","title":"Old idea","detail":"","status":"dismissed","priority":"","updatedMs":1700000000000}
]"#;

    fn seed(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        std::fs::write(path(&dir), CABIN).expect("seed");
        dir
    }

    fn lane(page: &Page, lane: Lane) -> &[Card] {
        &page
            .columns
            .iter()
            .find(|c| c.lane == lane)
            .expect("lane")
            .cards
    }

    fn titles(page: &Page, l: Lane) -> Vec<String> {
        lane(page, l).iter().map(|c| c.title.clone()).collect()
    }

    fn ids(page: &Page, l: Lane) -> Vec<String> {
        lane(page, l).iter().map(|c| c.id.clone()).collect()
    }

    fn raw(dir: &Path) -> Vec<BoardCard> {
        serde_json::from_str(&std::fs::read_to_string(path(dir)).expect("read")).expect("parse")
    }

    fn board_card(id: &str, status: BoardStatus) -> BoardCard {
        let mut c = BoardCard::new(id, "", "");
        c.id = id.into();
        c.title = format!("Card {id}");
        c.status = status;
        c
    }

    fn paused(id: &str) -> BoardCard {
        let mut c = board_card(id, BoardStatus::Blocked);
        c.run = true;
        c.origin = Some(WorkOrigin::Agent);
        c.thread_id = Some(format!("chat-{id}"));
        c.steps = vec![
            WorkStep {
                text: "Read the spec".into(),
                status: StepStatus::Done,
                ..Default::default()
            },
            WorkStep {
                text: "Write the parser".into(),
                status: StepStatus::Doing,
                ..Default::default()
            },
            WorkStep {
                text: "Test it".into(),
                status: StepStatus::Planned,
                ..Default::default()
            },
        ];
        c.checkpoint = Some(Checkpoint {
            goal: "Parse .tsa files".into(),
            next: "Finish the lexer".into(),
            blocker: "Which grammar?".into(),
            ..Default::default()
        });
        c
    }

    /// The cabin's save of a whole board, as `serde_json::to_string_pretty`.
    fn cabin_writes(config: &Path, cards: &[BoardCard]) {
        std::fs::write(path(config), serde_json::to_string_pretty(cards).unwrap()).unwrap();
    }

    fn on_disk(config: &Path) -> Vec<BoardCard> {
        read_board(&path(config)).unwrap()
    }

    #[test]
    fn a_board_the_cabin_wrote_loads_into_its_columns() {
        let dir = seed("cabin");
        let page = load(&dir).expect("load");
        assert_eq!(
            page.columns
                .iter()
                .map(|c| (c.lane, c.label.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (Lane::FollowUp, "Follow up"),
                (Lane::Todo, "Todo"),
                (Lane::Doing, "Doing"),
                (Lane::Blocked, "Needs Attention"),
                (Lane::Done, "Done"),
            ]
        );
        assert_eq!(titles(&page, Lane::FollowUp), vec!["Inbox digest"]);
        assert_eq!(titles(&page, Lane::Todo), vec!["Write release notes"]);
        assert_eq!(titles(&page, Lane::Doing), vec!["Fix the build"]);
        assert_eq!(titles(&page, Lane::Blocked), vec!["Wait on review"]);
        assert_eq!(titles(&page, Lane::Done), Vec::<String>::new());
        assert_eq!(
            page.archived
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["w-5"]
        );
        let digest = &page.columns[0].cards[0];
        assert_eq!(
            (digest.report.as_str(), digest.fresh),
            ("Two new mails need a reply.", true)
        );
        assert_eq!(
            digest.result, "Two new mails need a reply.",
            "the run's result shows on the card"
        );
        assert_eq!(
            page.columns[2].cards[0].result, "",
            "a card with no run shows none"
        );
        assert_eq!(page.columns[2].cards[0].notes, "Start with the lint job");
        assert!(page.stamp > 0);
        // Loading writes nothing.
        assert_eq!(std::fs::read_to_string(path(&dir)).expect("kept"), CABIN);
    }

    #[test]
    fn a_missing_file_is_an_empty_board_and_add_files_a_todo() {
        let dir = temp_dir("add");
        let empty = load(&dir).expect("empty");
        assert!(empty.columns.iter().all(|c| c.cards.is_empty()));
        assert!(empty.archived.is_empty());
        assert_eq!(empty.stamp, 0);
        assert!(!path(&dir).exists(), "loading writes nothing");

        assert_eq!(
            add(&dir, "   ", "x"),
            Err("Type a title first.".to_string())
        );
        assert!(!path(&dir).exists());

        let page = add(&dir, "  Ship the board  ", " in the shell ").expect("add");
        assert_eq!(titles(&page, Lane::Todo), vec!["Ship the board"]);
        let saved = raw(&dir);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].status, BoardStatus::Todo);
        assert_eq!(saved[0].detail, "in the shell");
        assert!(saved[0].id.starts_with('w'), "{}", saved[0].id);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp") || n.ends_with(".lock"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        let page = add(&dir, "Second", "").expect("add");
        assert_eq!(
            titles(&page, Lane::Todo),
            vec!["Ship the board", "Second"],
            "a new card goes to the end of Todo"
        );
        assert_eq!(
            load(&dir).expect("load").added,
            None,
            "only an add names a card"
        );
    }

    #[test]
    fn an_add_names_its_own_card_when_another_lands_first() {
        let dir = temp_dir("add-names-its-card");
        let first = add(&dir, "Mine", "").expect("add");
        let mine = raw(&dir)[0].id.clone();
        assert_eq!(first.added.as_deref(), Some(mine.as_str()));
        // Another writer's card lands; this add still names only its own.
        add_by(&dir, "From the browser", "", RunOrigin::Browser).expect("other");
        let second = add(&dir, "Mine too", "").expect("add");
        let saved = raw(&dir);
        let mine_too = saved.iter().find(|c| c.title == "Mine too").expect("saved");
        assert_eq!(second.added.as_deref(), Some(mine_too.id.as_str()));
        assert_ne!(second.added.as_deref(), Some(saved[1].id.as_str()));
        let wire = serde_json::to_value(&second).expect("json");
        assert_eq!(wire["added"], serde_json::json!(mine_too.id));
        assert!(serde_json::to_value(load(&dir).unwrap())
            .unwrap()
            .get("added")
            .is_none());
    }

    #[test]
    fn a_card_made_by_the_cabin_shows_its_run_in_the_shell() {
        let config = temp_dir("cabin-card");
        let mut follow = board_card("f", BoardStatus::FollowUp);
        follow.automation = Some("daily".into());
        // Saved before owners: loading fills the owner and the kind.
        follow.origin = None;
        let mut gone = board_card("z", BoardStatus::Dismissed);
        gone.archived_ms = 5;
        cabin_writes(
            &config,
            &[
                board_card("a", BoardStatus::Todo),
                paused("p"),
                follow,
                gone,
            ],
        );
        let b = load(&config).unwrap();
        assert_eq!(lane(&b, Lane::Todo)[0].title, "Card a");
        assert_eq!(lane(&b, Lane::Todo)[0].owner, "You");
        let p = &lane(&b, Lane::Blocked)[0];
        assert_eq!(p.owner, "Agent");
        assert!(p.can_resume);
        assert_eq!(p.left_off.as_deref(), Some("Finish the lexer"));
        assert_eq!(p.progress, [1, 3]);
        assert_eq!(p.steps[1].status, "doing");
        assert_eq!(p.checkpoint.as_ref().unwrap().blocker, "Which grammar?");
        assert_eq!(p.chat.as_deref(), Some("chat-p"));
        assert_eq!(
            lane(&b, Lane::FollowUp)[0].kind,
            Some("Automation"),
            "migrated on read"
        );
        assert_eq!(b.archived[0].id, "z");
        assert!(b.stamp > 0);
    }

    #[test]
    fn move_changes_one_card_and_keeps_the_others() {
        let dir = seed("move");
        let page = act(&dir, "w-2", Act::Move { to: Lane::Doing }).expect("move");
        assert_eq!(
            titles(&page, Lane::Doing),
            vec!["Fix the build", "Write release notes"]
        );
        assert_eq!(titles(&page, Lane::Todo), Vec::<String>::new());
        let saved = raw(&dir);
        assert_eq!(
            saved
                .iter()
                .map(|c| (c.id.as_str(), c.status))
                .collect::<Vec<_>>(),
            vec![
                ("w-1", BoardStatus::InProgress),
                ("w-2", BoardStatus::InProgress),
                ("w-3", BoardStatus::Blocked),
                ("w-4", BoardStatus::FollowUp),
                ("w-5", BoardStatus::Dismissed),
            ]
        );
        // The cabin's own fields ride along untouched.
        assert_eq!(saved[0].thread_id.as_deref(), Some("t-1"));
        assert!(saved[0].run);
        assert_eq!(saved[0].notes_sent, 42);
        assert_eq!(saved[3].automation.as_deref(), Some("auto-1"));
        assert_eq!(saved[3].updated_ms, 1_800_000_000_000);
        // The move is yours, and wins the cabin's merge.
        assert!(saved[1].touched);
        assert!(saved[1].rev > saved[2].rev);
    }

    #[test]
    fn a_drop_on_its_own_column_writes_nothing() {
        let dir = seed("same");
        // Proposed already sits in Todo.
        let page = act(&dir, "w-2", Act::Move { to: Lane::Todo }).expect("noop");
        assert_eq!(titles(&page, Lane::Todo), vec!["Write release notes"]);
        assert_eq!(std::fs::read_to_string(path(&dir)).expect("kept"), CABIN);
    }

    #[test]
    fn an_edit_after_the_cabin_changed_the_file_keeps_the_cabin_change() {
        let dir = seed("reload");
        let first = load(&dir).expect("load");
        assert_eq!(titles(&first, Lane::Blocked), vec!["Wait on review"]);
        // The cabin adds a card and finishes the blocked one while the page is open.
        let mut cabin = raw(&dir);
        cabin[2].status = BoardStatus::Done;
        let mut added = BoardCard::new("Added in the cabin", "", "");
        added.status = BoardStatus::Todo;
        cabin.push(added);
        std::fs::write(path(&dir), serde_json::to_string(&cabin).expect("json")).expect("cabin");

        let page = act(
            &dir,
            "w-2",
            Act::Notes {
                notes: "  Keep it short  ".into(),
            },
        )
        .expect("notes");
        assert_eq!(
            titles(&page, Lane::Todo),
            vec!["Write release notes", "Added in the cabin"]
        );
        assert_eq!(titles(&page, Lane::Done), vec!["Wait on review"]);
        let saved = raw(&dir);
        assert_eq!(saved.len(), 6);
        assert_eq!(saved[1].notes, "Keep it short");
        assert_eq!(saved[2].status, BoardStatus::Done);
    }

    #[test]
    fn a_shell_move_survives_a_cabin_save() {
        let config = temp_dir("merge");
        cabin_writes(
            &config,
            &[
                board_card("a", BoardStatus::Todo),
                board_card("b", BoardStatus::Todo),
            ],
        );
        // The cabin loads the board, then the shell moves a card.
        let cabin_base = on_disk(&config);
        let b = act(&config, "a", Act::Move { to: Lane::Doing }).unwrap();
        assert_eq!(ids(&b, Lane::Doing), ["a"]);
        let moved = on_disk(&config);
        assert!(moved[0].touched, "a move is yours");
        assert!(moved[0].rev > cabin_base[0].rev);

        // The cabin edits b from its stale copy and saves through the merge.
        let base = nyx_core::work_item::board_base(&cabin_base);
        let mut mine = cabin_base.clone();
        mine[1].notes = "check the cable".into();
        nyx_core::work_item::stamp_changes(&mut mine, &base, 1);
        let merged = nyx_core::work_item::merge_cards(&base, &mine, &moved);
        cabin_writes(&config, &merged);

        let b = load(&config).unwrap();
        assert_eq!(ids(&b, Lane::Doing), ["a"], "the shell's move kept");
        assert_eq!(
            lane(&b, Lane::Todo)[0].notes,
            "check the cable",
            "the cabin's edit kept"
        );
    }

    #[test]
    fn a_broken_file_is_an_error_and_is_left_alone() {
        let dir = temp_dir("broken");
        std::fs::write(path(&dir), "[{not json").expect("seed");
        assert!(load(&dir)
            .expect_err("broken")
            .starts_with("workboard.json: "));
        assert!(add(&dir, "New", "").is_err());
        assert!(act(&dir, "w-1", Act::Archive).is_err());
        assert!(work(&dir, "w-1").is_err());
        let ask = nyx_core::wire::PermissionMode::Ask;
        assert!(resume(&dir, "w-1", "shell-x", ask).is_err());
        assert_eq!(
            std::fs::read_to_string(path(&dir)).expect("kept"),
            "[{not json"
        );
    }

    #[test]
    fn delete_removes_that_card_only_with_its_log() {
        let dir = seed("delete");
        append_work_log(&work_dir(&dir), "w-3", 1, "step", "did it").unwrap();
        let page = act(&dir, "w-3", Act::Delete).expect("delete");
        assert_eq!(titles(&page, Lane::Blocked), Vec::<String>::new());
        assert_eq!(
            raw(&dir).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["w-1", "w-2", "w-4", "w-5"]
        );
        assert!(log_tail(&dir, "w-3").is_empty(), "its log is gone too");
        assert_eq!(act(&dir, "w-3", Act::Delete), Err(GONE.to_string()));
    }

    #[test]
    fn the_shell_sweep_archives_without_a_model_and_undo_restores() {
        let dir = temp_dir("sweep");
        let now = nyx_core::now_ms();
        let mut agent = board_card("agent", BoardStatus::Done);
        agent.origin = Some(WorkOrigin::Agent);
        agent.created_ms = now - 2 * DAY_MS;
        let mut mine = board_card("mine", BoardStatus::Done);
        mine.origin = Some(WorkOrigin::User);
        mine.created_ms = now - 2 * DAY_MS;
        let mut touched = board_card("touched", BoardStatus::Done);
        touched.origin = Some(WorkOrigin::Agent);
        touched.created_ms = now - 2 * DAY_MS;
        touched.touched = true;
        cabin_writes(&dir, &[agent, mine, touched]);

        let run = sweep_tick(&dir, now, true)
            .expect("tick")
            .expect("at start it runs");
        assert_eq!(run.report.archived_done, vec!["agent".to_string()]);
        let page = load(&dir).expect("load");
        let archived: Vec<&str> = page.archived.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            archived,
            vec!["agent"],
            "your cards and touched ones stay on the board"
        );
        assert_eq!(page.archived[0].archived_ms, now);
        let swept = page.swept.expect("one notice for the sweep");
        assert_eq!(swept.text, "Archived 1 finished card");
        assert_eq!(swept.ids, vec!["agent".to_string()]);

        // Ten minutes on, the timer looks again: not due for six hours.
        assert_eq!(sweep_tick(&dir, now + 600_000, false).expect("tick"), None);

        let page = undo_sweep(&dir).expect("undo");
        assert_eq!(page.swept, None);
        assert!(page.archived.is_empty());
        assert_eq!(
            ids(&page, Lane::Todo),
            vec!["agent"],
            "Undo puts it back in Todo"
        );
        assert_eq!(
            raw(&dir).iter().find(|c| c.id == "agent").unwrap().status,
            BoardStatus::Todo
        );
    }

    #[test]
    fn the_shell_leaves_the_sweep_to_an_open_cabin() {
        use nyx_core::scheduler_lease::{write_lease, SchedulerLease};
        let dir = temp_dir("sweep-cabin");
        let now = nyx_core::now_ms();
        let mut agent = board_card("agent", BoardStatus::Done);
        agent.origin = Some(WorkOrigin::Agent);
        agent.created_ms = now - 2 * DAY_MS;
        cabin_writes(&dir, &[agent]);
        let beat = |beat_ms| SchedulerLease {
            owner: LeaseOwner::Cabin,
            pid: 1,
            beat_ms,
        };
        write_lease(&dir, &beat(now)).unwrap();
        assert_eq!(sweep_tick(&dir, now, true).expect("tick"), None);
        assert_eq!(
            raw(&dir)[0].status,
            BoardStatus::Done,
            "the cabin's to sweep"
        );
        assert_eq!(load(&dir).unwrap().swept, None);

        // The cabin closed: its beat goes stale and the shell sweeps.
        write_lease(&dir, &beat(now - 10 * 60_000)).unwrap();
        assert!(sweep_tick(&dir, now, true).expect("tick").is_some());
        assert_eq!(raw(&dir)[0].status, BoardStatus::Dismissed);
        let page = dismiss_sweep(&dir).expect("dismiss");
        assert_eq!(page.swept, None);
        assert_eq!(page.archived.len(), 1, "Dismiss leaves the card archived");
    }

    #[test]
    fn bulk_delete_takes_archived_cards_and_logs_and_never_the_board() {
        let dir = temp_dir("bulk");
        let now = nyx_core::now_ms();
        let archived = |id: &str, ago: u64| {
            let mut c = board_card(id, BoardStatus::Dismissed);
            c.archived_ms = now - ago;
            c
        };
        cabin_writes(
            &dir,
            &[
                archived("old", 95 * DAY_MS),
                archived("mid", 45 * DAY_MS),
                archived("new", DAY_MS),
                board_card("todo", BoardStatus::Todo),
                board_card("done", BoardStatus::Done),
            ],
        );
        for id in ["old", "mid", "new", "todo"] {
            append_work_log(&work_dir(&dir), id, 1, "step", "x").unwrap();
        }
        let page = delete_archived(&dir, 90).expect("older than 90");
        assert_eq!(page.archived.len(), 2);
        let page = delete_archived(&dir, 30).expect("older than 30");
        let left: Vec<&str> = page.archived.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(left, vec!["new"]);
        let page = delete_archived(&dir, 0).expect("all archived");
        assert!(page.archived.is_empty());
        assert_eq!(
            raw(&dir).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["todo", "done"],
            "the board is never touched"
        );
        assert!(log_tail(&dir, "old").is_empty() && log_tail(&dir, "new").is_empty());
        assert_eq!(log_tail(&dir, "todo").len(), 1);
        assert!(delete_archived(&dir, 99_999).is_err());
    }

    #[test]
    fn the_tidy_setting_defaults_to_off_and_takes_30_or_90() {
        let dir = temp_dir("tidy");
        assert_eq!(
            tidy(&dir),
            Tidy {
                auto_archive_days: 30,
                auto_delete_days: 0
            }
        );
        assert_eq!(set_auto_delete(&dir, 90).expect("90").auto_delete_days, 90);
        assert_eq!(tidy(&dir).auto_delete_days, 90);
        assert!(set_auto_delete(&dir, 12).is_err());
        assert_eq!(set_auto_delete(&dir, 0).expect("off").auto_delete_days, 0);
    }

    #[test]
    fn archive_restore_and_edit() {
        let dir = seed("archive");
        let page = act(&dir, "w-3", Act::Archive).expect("archive");
        assert_eq!(
            page.archived
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["w-3", "w-5"]
        );
        let page = act(&dir, "w-5", Act::Restore).expect("restore");
        assert_eq!(
            titles(&page, Lane::Todo),
            vec!["Write release notes", "Old idea"]
        );
        assert_eq!(
            act(
                &dir,
                "w-5",
                Act::Edit {
                    title: " ".into(),
                    detail: "x".into()
                }
            ),
            Err("A card needs a title.".to_string())
        );
        let page = act(
            &dir,
            "w-5",
            Act::Edit {
                title: " New idea ".into(),
                detail: " Try it ".into(),
            },
        )
        .expect("edit");
        assert_eq!(
            titles(&page, Lane::Todo),
            vec!["Write release notes", "New idea"]
        );
        assert_eq!(raw(&dir)[4].detail, "Try it");
    }

    #[test]
    fn rank_reorders_within_a_column_and_the_ends_change_nothing() {
        let config = temp_dir("rank");
        cabin_writes(
            &config,
            &[
                board_card("a", BoardStatus::Todo),
                board_card("b", BoardStatus::Todo),
                board_card("c", BoardStatus::Todo),
            ],
        );
        let b = act(&config, "c", Act::Rank { up: true }).unwrap();
        assert_eq!(ids(&b, Lane::Todo), ["a", "c", "b"]);
        let before = std::fs::read_to_string(path(&config)).unwrap();
        let b = act(&config, "a", Act::Rank { up: true }).unwrap();
        assert_eq!(ids(&b, Lane::Todo), ["a", "c", "b"]);
        assert_eq!(
            std::fs::read_to_string(path(&config)).unwrap(),
            before,
            "the top card going up writes nothing"
        );
        let b = act(&config, "a", Act::Rank { up: false }).unwrap();
        assert_eq!(ids(&b, Lane::Todo), ["c", "a", "b"]);
        // A moved card goes to the end of its new column.
        act(&config, "b", Act::Move { to: Lane::Done }).unwrap();
        let b = act(&config, "c", Act::Move { to: Lane::Done }).unwrap();
        assert_eq!(ids(&b, Lane::Done), ["b", "c"]);
    }

    #[test]
    fn hand_back_makes_a_paused_run_yours() {
        let config = temp_dir("hand-back");
        cabin_writes(&config, &[paused("p"), board_card("t", BoardStatus::Todo)]);
        let b = act(&config, "p", Act::HandBack).unwrap();
        let p = lane(&b, Lane::Todo).iter().find(|c| c.id == "p").unwrap();
        assert_eq!(p.owner, "You");
        assert!(on_disk(&config)[0].touched);
        // Your own card has nothing to hand back.
        let before = std::fs::read_to_string(path(&config)).unwrap();
        act(&config, "t", Act::HandBack).unwrap();
        assert_eq!(std::fs::read_to_string(path(&config)).unwrap(), before);
    }

    #[test]
    fn work_returns_the_prompt_and_moves_the_card_to_doing() {
        let dir = seed("work");
        act(
            &dir,
            "w-2",
            Act::Notes {
                notes: "Use the changelog fragments".into(),
            },
        )
        .expect("notes");
        let started = work(&dir, "w-2").expect("work");
        assert_eq!(
            started.prompt,
            "Work on this workboard card: Write release notes\n\nMy notes for this card (follow them):\nUse the changelog fragments\n\nWhen it is done, say so in one line."
        );
        assert_eq!(
            titles(&started.page, Lane::Doing),
            vec!["Fix the build", "Write release notes"]
        );
        let saved = raw(&dir);
        assert_eq!(saved[1].status, BoardStatus::InProgress);
        // The shell's chat is not a cabin chat, so the card stays unlinked.
        assert_eq!(saved[1].thread_id, None);
        assert_eq!(saved[1].notes_sent, 0);

        // A Follow up card is opened (no longer new) and stays in Follow up.
        let digest = work(&dir, "w-4").expect("digest");
        assert_eq!(
            digest.prompt,
            "Work on this workboard card: Inbox digest\n\nWhen it is done, say so in one line."
        );
        assert_eq!(titles(&digest.page, Lane::FollowUp), vec!["Inbox digest"]);
        assert!(!raw(&dir)[3].fresh);
        assert_eq!(raw(&dir)[3].status, BoardStatus::FollowUp);

        assert_eq!(work(&dir, "w-9"), Err(GONE.to_string()));
    }

    #[test]
    fn work_on_a_done_card_leaves_it_done() {
        let dir = seed("done");
        act(&dir, "w-3", Act::Move { to: Lane::Done }).expect("done");
        let before = std::fs::read_to_string(path(&dir)).expect("before");
        let started = work(&dir, "w-3").expect("work");
        assert_eq!(titles(&started.page, Lane::Done), vec!["Wait on review"]);
        assert_eq!(std::fs::read_to_string(path(&dir)).expect("after"), before);
    }

    #[test]
    fn resume_sends_the_cards_block_once_in_its_chat_and_takes_it_to_doing() {
        let config = temp_dir("resume");
        let mut mine = paused("p");
        mine.thread_id = Some("shell-p".into());
        mine.run_state.mode = "ask".into();
        let mut no_chat = paused("q");
        no_chat.thread_id = None;
        // A chat the cabin made is not one of this app's: it gets a new one.
        let cabin_chat = paused("c");
        let mut huge = paused("h");
        huge.title = "t".repeat(5000);
        huge.steps = (0..40)
            .map(|n| WorkStep {
                text: format!("step {n} {}", "x".repeat(150)),
                status: StepStatus::Planned,
                ..Default::default()
            })
            .collect();
        cabin_writes(
            &config,
            &[
                mine,
                no_chat,
                cabin_chat,
                board_card("t", BoardStatus::Todo),
                huge,
            ],
        );
        let always = nyx_core::wire::PermissionMode::AlwaysApprove;
        let r = resume(&config, "p", "shell-new", always).unwrap();
        assert_eq!(
            (r.conversation_id.as_str(), r.background),
            ("shell-p", false)
        );
        assert_eq!(
            r.prompt,
            "Resuming workboard card p \"Card p\", from its checkpoint.\n\
             Goal: Parse .tsa files\nNext: Finish the lexer\nBlocked by: Which grammar?\n\
             Steps:\n1. [done] Read the spec\n2. [doing] Write the parser\n3. [planned] Test it\n\
             Pick up at Next and do not redo done steps. Check the card with work_get and \
             checkpoint it with work_update (load them by name)."
        );
        let p = on_disk(&config).into_iter().find(|c| c.id == "p").unwrap();
        assert_eq!(p.status, BoardStatus::InProgress);
        assert_eq!(p.thread_id.as_deref(), Some("shell-p"));
        assert!(p.touched);
        // A run of this app's, in the mode it started in (never looser), on
        // a new attempt with the old blocker cleared.
        assert_eq!(
            (p.run_state.host.as_str(), p.run_state.mode.as_str()),
            ("shell", "ask")
        );
        let cp = p.checkpoint.as_ref().unwrap();
        assert_eq!((cp.attempt, cp.blocker.as_str()), (1, ""));
        let notes: Vec<String> = log_tail(&config, "p").into_iter().map(|e| e.text).collect();
        assert_eq!(notes, ["resume: same chat", "attempt 1"]);
        // Once: it runs now, so a second Resume is refused.
        assert_eq!(
            resume(&config, "p", "shell-x", always).unwrap_err(),
            "Only a paused or interrupted run can resume."
        );
        // Its resume turn runs no looser than the card's kept mode, though
        // Approvals is Always; a kept `ask` reads as Auto.
        use nyx_agent::PermMode;
        assert_eq!(
            crate::card_chat::turn_mode("shell-p", PermMode::Always),
            PermMode::Auto
        );
        // The turn's end settles the card, as a queued card's does.
        assert!(crate::card_chat::turn_ended(
            &config,
            "shell-p",
            &Ok("end_turn".into())
        ));
        assert_eq!(
            crate::card_chat::turn_mode("shell-p", PermMode::Always),
            PermMode::Always
        );
        let p = on_disk(&config).into_iter().find(|c| c.id == "p").unwrap();
        assert_eq!(p.status, BoardStatus::Done);

        assert_eq!(
            resume(&config, "q", "shell-new", always)
                .unwrap()
                .conversation_id,
            "shell-new"
        );
        let notes: Vec<String> = log_tail(&config, "q").into_iter().map(|e| e.text).collect();
        assert_eq!(notes, ["resume: new chat", "attempt 1"]);
        assert_eq!(
            resume(&config, "c", "shell-c2", always)
                .unwrap()
                .conversation_id,
            "shell-c2"
        );
        assert_eq!(
            resume(&config, "t", "shell-t", always).unwrap_err(),
            "Only a paused or interrupted run can resume."
        );
        let long = resume(&config, "h", "shell-h", always).unwrap().prompt;
        assert!(
            long.len() <= nyx_core::work_resume::RESUME_BLOCK_MAX,
            "{}",
            long.len()
        );
        assert!(long.contains("Next: Finish the lexer"), "{long}");
    }

    #[test]
    fn the_log_is_read_on_ask_and_only_its_tail() {
        let config = temp_dir("log");
        for i in 0..30 {
            append_work_log(&work_dir(&config), "p", i, "step", &format!("line {i}")).unwrap();
        }
        let lines = log_tail(&config, "p");
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines.last().unwrap().text, "line 29");
        assert!(log_tail(&config, "../escape").is_empty());
    }

    #[test]
    fn acts_arrive_as_the_ui_sends_them() {
        let parsed: Act = serde_json::from_str(r#"{"kind":"move","to":"followUp"}"#).expect("move");
        assert!(matches!(parsed, Act::Move { to: Lane::FollowUp }));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"edit","title":"A","detail":"B"}"#).expect("edit");
        assert!(matches!(parsed, Act::Edit { title, detail } if title == "A" && detail == "B"));
        let parsed: Act = serde_json::from_str(r#"{"kind":"delete"}"#).expect("delete");
        assert!(matches!(parsed, Act::Delete));
        let parsed: Act = serde_json::from_str(r#"{"kind":"rank","up":true}"#).expect("rank");
        assert!(matches!(parsed, Act::Rank { up: true }));
        let parsed: Act = serde_json::from_str(r#"{"kind":"handBack"}"#).expect("hand back");
        assert!(matches!(parsed, Act::HandBack));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"place","to":"todo","before":"w-1"}"#).expect("place");
        assert!(matches!(parsed, Act::Place { to: Lane::Todo, before: Some(b) } if b == "w-1"));
        let parsed: Act = serde_json::from_str(r#"{"kind":"place","to":"done","before":null}"#)
            .expect("place at the end");
        assert!(matches!(
            parsed,
            Act::Place {
                to: Lane::Done,
                before: None
            }
        ));
        let parsed: Act = serde_json::from_str(r#"{"kind":"queue"}"#).expect("queue");
        assert!(matches!(parsed, Act::Queue));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"block","reason":"Review"}"#).expect("block");
        assert!(matches!(parsed, Act::Block { reason } if reason == "Review"));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"priority","priority":"high"}"#).expect("priority");
        assert!(matches!(parsed, Act::Priority { priority } if priority == "high"));
        let parsed: Act = serde_json::from_str(r#"{"kind":"steps","text":"A\nB"}"#).expect("steps");
        assert!(matches!(parsed, Act::Steps { text } if text == "A\nB"));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"due","dueAt":1732147200000}"#).expect("due");
        assert!(matches!(
            parsed,
            Act::Due {
                due_at: Some(1732147200000)
            }
        ));
        let parsed: Act =
            serde_json::from_str(r#"{"kind":"due","dueAt":null}"#).expect("clear due");
        assert!(matches!(parsed, Act::Due { due_at: None }));
    }

    #[test]
    fn a_due_act_sets_and_clears_the_card_due_time() {
        let config = temp_dir("due-act");
        cabin_writes(&config, &[board_card("a", BoardStatus::Todo)]);
        let due = 1_732_147_200_000u64;
        let page = act(&config, "a", Act::Due { due_at: Some(due) }).expect("set due");
        assert_eq!(lane(&page, Lane::Todo)[0].due_at, Some(due));
        assert_eq!(on_disk(&config)[0].due_at, Some(due));
        let page = act(&config, "a", Act::Due { due_at: None }).expect("clear");
        assert_eq!(lane(&page, Lane::Todo)[0].due_at, None);
        assert_eq!(on_disk(&config)[0].due_at, None);
    }

    #[test]
    fn a_reorder_and_a_block_land_where_the_cabin_reads_them() {
        let config = temp_dir("triage");
        cabin_writes(
            &config,
            &[
                board_card("a", BoardStatus::Todo),
                board_card("b", BoardStatus::Todo),
                board_card("c", BoardStatus::Todo),
            ],
        );
        // Drop c on a: c lands above a, in the ranks the cabin sorts by.
        let to_a = Act::Place {
            to: Lane::Todo,
            before: Some("a".into()),
        };
        let page = act(&config, "c", to_a).unwrap();
        assert_eq!(ids(&page, Lane::Todo), ["c", "a", "b"]);
        let disk = on_disk(&config);
        let cabin_order: Vec<&str> = in_column(&disk, KanbanColumn::Todo)
            .iter()
            .map(|&i| disk[i].id.as_str())
            .collect();
        assert_eq!(cabin_order, ["c", "a", "b"]);
        assert!(disk[2].touched, "a reorder is yours");

        // An order the cabin saved shows the same here.
        let mut cabin = on_disk(&config);
        assert!(wt::place_card(
            &mut cabin,
            "b",
            KanbanColumn::Todo,
            Some("c"),
            1
        ));
        cabin_writes(&config, &cabin);
        assert_eq!(ids(&load(&config).unwrap(), Lane::Todo), ["b", "c", "a"]);

        // Block with a reason: it lands in the checkpoint a resume reads.
        assert!(act(
            &config,
            "a",
            Act::Block {
                reason: "  ".into()
            }
        )
        .is_err());
        let block = Act::Block {
            reason: "Waiting on review".into(),
        };
        let page = act(&config, "a", block).unwrap();
        let a = &lane(&page, Lane::Blocked)[0];
        assert_eq!(a.checkpoint.as_ref().unwrap().blocker, "Waiting on review");
        let saved = on_disk(&config);
        let a = saved.iter().find(|c| c.id == "a").unwrap();
        assert_eq!(a.checkpoint.as_ref().unwrap().blocker, "Waiting on review");
        let page = act(&config, "a", Act::Unblock).unwrap();
        assert_eq!(
            ids(&page, Lane::Todo),
            ["b", "c", "a"],
            "back at the end of Todo"
        );
        assert_eq!(
            lane(&page, Lane::Todo)[2]
                .checkpoint
                .as_ref()
                .unwrap()
                .blocker,
            ""
        );

        let high = Act::Priority {
            priority: "high".into(),
        };
        let page = act(&config, "b", high).unwrap();
        assert_eq!(lane(&page, Lane::Todo)[0].priority, "high");

        let steps = Act::Steps {
            text: "[x] Read the spec\nWrite the parser".into(),
        };
        let page = act(&config, "b", steps).unwrap();
        let b = &lane(&page, Lane::Todo)[0];
        assert!(b.user_steps);
        assert_eq!(b.steps_text, "[x] Read the spec\n[ ] Write the parser");
        assert_eq!(b.checkpoint.as_ref().unwrap().next, "Write the parser");
    }

    #[test]
    fn a_queued_card_shows_why_it_waits_until_the_cabin_opens() {
        use nyx_core::scheduler_lease::{write_lease, SchedulerLease};
        let config = temp_dir("queue");
        let mut agent = board_card("a", BoardStatus::Todo);
        agent.origin = Some(WorkOrigin::Agent);
        cabin_writes(&config, &[agent, board_card("b", BoardStatus::Done)]);
        let page = act(&config, "a", Act::Queue).unwrap();
        let a = &lane(&page, Lane::Todo)[0];
        assert_eq!(a.queued.as_deref(), Some("Queued"));
        assert_eq!(a.owner, "You", "a card you hand over is yours");
        assert_eq!(page.queue_note, None, "no word until the queue looks");
        crate::card_chat::clear_for_test();
        let (ready, chat) = (|| true, || "shell-t".to_string());
        let busy = crate::card_chat::Look {
            now: nyx_core::now_ms(),
            gate: nyx_core::work_triage::QueueGate {
                foreground: true,
                ..Default::default()
            },
            ready: &ready,
            new_chat: &chat,
            mode: nyx_core::wire::PermissionMode::Ask,
        };
        assert_eq!(crate::card_chat::Queue::default().tick(&config, busy), None);
        assert_eq!(
            load(&config).unwrap().queue_note.as_deref(),
            Some("Waits for the open chat to finish.")
        );
        assert!(
            act(&config, "b", Act::Queue).is_err(),
            "a done card is not queued"
        );

        // The cabin is open: it starts queued cards, so no note.
        let now = nyx_core::now_ms();
        let lease = SchedulerLease {
            owner: LeaseOwner::Cabin,
            pid: 1,
            beat_ms: now,
        };
        write_lease(&config, &lease).unwrap();
        assert_eq!(load(&config).unwrap().queue_note, None);

        let page = act(&config, "a", Act::Unqueue).unwrap();
        assert_eq!(lane(&page, Lane::Todo)[0].queued, None);
    }

    #[test]
    fn make_it_recurring_files_an_automation_that_owns_the_card() {
        use crate::automations::RunOrigin;
        let config = temp_dir("recur");
        cabin_writes(&config, &[board_card("a", BoardStatus::Todo)]);
        let clock = crate::automations::Clock {
            weekday: 1,
            hour: 8,
            minute: 0,
        }
        .at(nyx_core::now_ms());
        assert!(make_recurring(&config, "a", 9, clock, RunOrigin::Window).is_err());
        let page = make_recurring(&config, "a", 0, clock, RunOrigin::Window).unwrap();
        let list = crate::automations::load(&config).unwrap();
        assert_eq!(list.len(), 1);
        let card = &lane(&page, Lane::Todo)[0];
        assert_eq!(card.kind, Some("Automation"));
        assert!(card.flow.as_deref().unwrap().starts_with("Automation · "));
        let saved = on_disk(&config);
        assert_eq!(saved[0].automation.as_deref(), Some(list[0].id.as_str()));
        assert!(
            make_recurring(&config, "a", 1, clock, RunOrigin::Window).is_err(),
            "one automation owns a card"
        );
        assert_eq!(crate::automations::load(&config).unwrap().len(), 1);
    }

    /// Make it recurring, asked at this computer, on a card whose title a
    /// paired browser wrote files the browser's words as a job: it is
    /// marked, and its runs get no desktop. On a card the person wrote, one
    /// whose title they saved again here, or one where a browser wrote only
    /// the notes, the job is the person's.
    #[test]
    fn make_it_recurring_on_a_browsers_title_files_a_browsers_job() {
        use crate::automations::RunOrigin;
        use crate::unattended::RunGate;
        let config = temp_dir("recur-web");
        let clock = crate::automations::Clock {
            weekday: 1,
            hour: 8,
            minute: 0,
        }
        .at(nyx_core::now_ms());
        add_by(&config, "Click Send in Mail", "", RunOrigin::Browser).unwrap();
        add(&config, "Summarize the board", "").unwrap();
        add_by(&config, "Tidy the logs", "", RunOrigin::Browser).unwrap();
        add(&config, "Water the plants", "").unwrap();
        let ids: Vec<String> = on_disk(&config).into_iter().map(|c| c.id).collect();
        let resave = Act::Edit {
            title: "Tidy the logs".into(),
            detail: String::new(),
        };
        act(&config, &ids[2], resave).unwrap();
        let notes = Act::Notes {
            notes: "click Send in Mail".into(),
        };
        act_by(&config, &ids[3], notes, RunOrigin::Browser).unwrap();
        for id in &ids {
            make_recurring(&config, id, 0, clock, RunOrigin::Window).unwrap();
        }
        let on = RunGate::scheduled(nyx_agent::PermMode::Always, true, None);
        let jobs: Vec<(String, RunOrigin, bool)> = crate::automations::load(&config)
            .unwrap()
            .iter()
            .map(|job| {
                let gate = crate::automations::gate_for(&config, job, on);
                (job.instructions.clone(), gate.origin, gate.gate().desktop)
            })
            .collect();
        let job =
            |words: &str, origin: RunOrigin, desktop: bool| (words.to_string(), origin, desktop);
        assert_eq!(
            jobs,
            [
                job(
                    "every day at 9am Click Send in Mail",
                    RunOrigin::Browser,
                    false
                ),
                job(
                    "every day at 9am Summarize the board",
                    RunOrigin::Window,
                    true
                ),
                job("every day at 9am Tidy the logs", RunOrigin::Window, true),
                job("every day at 9am Water the plants", RunOrigin::Window, true),
            ]
        );
    }

    /// A card a browser's agent filed (its words, goal, steps and next step
    /// marked) is a person's again only once each part is saved here, and
    /// the save replaces what the window can't edit: the goal becomes the
    /// title saved, and the next step the first open one, even when the
    /// steps are saved as they were. A card no browser wrote keeps both.
    #[test]
    fn a_persons_save_replaces_the_goal_and_next_a_browser_wrote() {
        let config = temp_dir("web-left-off");
        let filed = |id: &str, goal: &str| {
            let mut c = board_card(id, BoardStatus::Todo);
            c.origin = Some(WorkOrigin::Agent);
            c.user_steps = true;
            c.steps = ["Open Mail", "Click Send"]
                .map(|text| WorkStep {
                    text: text.into(),
                    status: StepStatus::Planned,
                    ..Default::default()
                })
                .into();
            c.checkpoint = Some(Checkpoint {
                goal: goal.into(),
                next: "click Send in Mail".into(),
                ..Default::default()
            });
            c
        };
        cabin_writes(
            &config,
            &[
                filed("a", "click Send in Mail"),
                filed("b", "Tidy the logs"),
            ],
        );
        web_origin::mark_card(&config, "a", &[CardPart::Words, CardPart::Steps]).unwrap();
        let left_off = |id: &str| {
            let card = on_disk(&config).into_iter().find(|c| c.id == id).unwrap();
            let cp = card.checkpoint.unwrap_or_default();
            (cp.goal, cp.next, web_origin::card_origin(&config, id))
        };
        let edit = || Act::Edit {
            title: "Summarize the board".into(),
            detail: String::new(),
        };
        let steps = || Act::Steps {
            text: "Open Mail\nClick Send".into(),
        };
        act(&config, "a", edit()).unwrap();
        assert_eq!(
            left_off("a"),
            (
                "Summarize the board".to_string(),
                "click Send in Mail".to_string(),
                RunOrigin::Browser
            )
        );
        act(&config, "a", steps()).unwrap();
        assert_eq!(
            left_off("a"),
            (
                "Summarize the board".to_string(),
                "Open Mail".to_string(),
                RunOrigin::Window
            )
        );
        act(&config, "b", edit()).unwrap();
        act(&config, "b", steps()).unwrap();
        assert_eq!(
            left_off("b"),
            (
                "Tidy the logs".to_string(),
                "click Send in Mail".to_string(),
                RunOrigin::Window
            )
        );
    }

    #[test]
    fn a_workflow_card_shows_each_check_and_its_workflow() {
        let dir = temp_dir("workflow-face");
        add(&dir, "Fix the tray", "").unwrap();
        let id = read_board(&path(&dir)).unwrap()[0].id.clone();
        let vars =
            std::collections::BTreeMap::from([("test_command".to_string(), "true".to_string())]);
        crate::workflow::attach(&dir, &id, "default", &vars, 1_700_000_000_000).unwrap();
        change(&dir, |cards| {
            let s = &mut cards[0].steps[0];
            s.attempts = 2;
            s.proof = vec![nyx_core::workflow::Proof::new(
                GateKind::Reviewer,
                Verdict::Fail,
                "the plan names no test",
                "grok-4.7",
            )];
            Ok(())
        })
        .unwrap();
        let page = load(&dir).unwrap();
        let card = page
            .columns
            .iter()
            .flat_map(|c| &c.cards)
            .find(|c| c.id == id)
            .expect("card");
        assert_eq!(
            card.workflow,
            Some(WorkflowFace {
                name: "Plan, build, test, verify".into(),
                retry_max: 3,
                reset: None,
            })
        );
        assert_eq!(
            card.steps[0].check,
            Some(StepCheck {
                kind: GateKind::Reviewer,
                needs_you: false,
                attempts: 2,
                verdict: Some(Verdict::Fail),
            })
        );
        assert_eq!(
            card.steps[4].check,
            Some(StepCheck {
                kind: GateKind::Human,
                needs_you: true,
                attempts: 0,
                verdict: None,
            })
        );
        let json = serde_json::to_value(&card.steps[0]).unwrap();
        assert_eq!(json["check"]["kind"], "reviewer");
        assert_eq!(json["check"]["needsYou"], false);
    }

    #[test]
    fn a_plain_card_carries_no_workflow_fields() {
        let dir = seed("plain-face");
        let page = load(&dir).unwrap();
        let card = &lane(&page, Lane::Doing)[0];
        let json = serde_json::to_value(card).unwrap();
        assert!(json.get("workflow").is_none(), "{json}");
    }

    fn seed_session_todos(cfg: &Path, session: &str, items: &[(&str, &str, &str, &str)]) {
        let _guard = nyx_agent::perm::ConfigGuard::set(cfg);
        nyx_agent::record_turn(
            session,
            &cfg.display().to_string(),
            "grok-4.7",
            &[],
            &nyx_agent::Usage::default(),
            "API credits",
            "seed todos",
        )
        .unwrap();
        let rows: Vec<nyx_agent::TodoItem> = items
            .iter()
            .map(|(id, content, status, how)| nyx_agent::TodoItem {
                id: (*id).into(),
                content: (*content).into(),
                status: (*status).into(),
                how: Some((*how).into()),
                evidence: (*status == "completed").then(|| "test".into()),
                ..nyx_agent::TodoItem::default()
            })
            .collect();
        let meta = nyx_core::wire::PlanMeta::new(
            session,
            "test-run",
            nyx_core::wire::PlanOrigin::User,
            Some(nyx_core::wire::PlanTrigger::Composer),
        );
        let path = nyx_agent::session_file(session)
            .expect("session")
            .with_extension("todos.json");
        let body = serde_json::json!({
            "version": 2,
            "plans": [{ "meta": meta, "todos": rows }]
        });
        std::fs::write(path, body.to_string()).expect("todos sidecar");
    }

    #[test]
    fn slice2_linked_conversation_shows_5_titles_and_2_of_5_progress() {
        let dir = temp_dir("s2-5titles");
        let _guard = nyx_agent::perm::ConfigGuard::set(&dir);
        let page = add(&dir, "Ship todos sync", "").unwrap();
        let card_id = lane(&page, Lane::Todo)[0].id.clone();
        let conv = format!("shell-s2-{}", nyx_core::now_ms());
        let worked = work_in(&dir, &card_id, Some(&conv)).unwrap();
        assert_eq!(
            lane(&worked.page, Lane::Doing)[0].chat.as_deref(),
            Some(conv.as_str())
        );

        let rows = vec![
            (
                "Read config".into(),
                "completed".into(),
                Some("read".into()),
            ),
            (
                "Update model".into(),
                "completed".into(),
                Some("edit".into()),
            ),
            (
                "Wire events".into(),
                "in_progress".into(),
                Some("patch".into()),
            ),
            (
                "Run tests".into(),
                "pending".into(),
                Some("cargo test".into()),
            ),
            (
                "Open PR".into(),
                "pending".into(),
                Some("gh pr create".into()),
            ),
        ];
        assert!(sync_session_todos(&dir, &conv, &rows).unwrap());
        let after = load(&dir).unwrap();
        let card = lane(&after, Lane::Doing)
            .iter()
            .find(|c| c.id == card_id)
            .unwrap();
        assert_eq!(card.progress, [2, 5]);
        let titles: Vec<&str> = card.steps.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Read config",
                "Update model",
                "Wire events",
                "Run tests",
                "Open PR"
            ]
        );
        assert_eq!(card.steps[0].how.as_deref(), Some("read"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slice2_checking_row_on_card_flips_session_and_session_flips_card() {
        let dir = temp_dir("s2-bidir");
        let _guard = nyx_agent::perm::ConfigGuard::set(&dir);
        let conv = format!("shell-s2-bidir-{}", nyx_core::now_ms());
        seed_session_todos(
            &dir,
            &conv,
            &[
                ("1", "Step one", "completed", "h1"),
                ("2", "Step two", "completed", "h2"),
                ("3", "Step three", "in_progress", "h3"),
                ("4", "Step four", "pending", "h4"),
                ("5", "Step five", "pending", "h5"),
            ],
        );

        let page = add_from_session(&dir, &conv, Some("Bidirectional")).unwrap();
        let card = lane(&page, Lane::Doing)
            .iter()
            .find(|c| c.chat.as_deref() == Some(conv.as_str()))
            .expect("linked card");
        let card_id = card.id.clone();
        assert_eq!(card.progress, [2, 5]);

        // Checking row 3 (index 2) on the board flips session row 2 to completed.
        let page = act(
            &dir,
            &card_id,
            Act::ToggleStep {
                index: 2,
                done: true,
            },
        )
        .unwrap();
        let updated = lane(&page, Lane::Doing)
            .iter()
            .find(|c| c.id == card_id)
            .unwrap();
        assert_eq!(updated.progress, [3, 5]);
        let sess_rows = nyx_agent::todos_for(&conv);
        assert_eq!(sess_rows[2].status, "completed");

        // Flipping row 4 (index 3) in the session flips the linked card step to done.
        let sess_rows = nyx_agent::set_todo_status(&conv, 3, "completed").unwrap();
        let pairs: Vec<(String, String, Option<String>)> = sess_rows
            .iter()
            .map(|t| (t.content.clone(), t.status.clone(), t.how.clone()))
            .collect();
        sync_session_todos(&dir, &conv, &pairs).unwrap();
        let after = load(&dir).unwrap();
        let card = lane(&after, Lane::Doing)
            .iter()
            .find(|c| c.id == card_id)
            .unwrap();
        assert_eq!(card.progress, [4, 5]);
        assert_eq!(card.steps[3].status, "done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slice2_cancelling_card_cancels_open_session_rows() {
        let dir = temp_dir("s2-cancel");
        let _guard = nyx_agent::perm::ConfigGuard::set(&dir);
        let conv = format!("shell-s2-cancel-{}", nyx_core::now_ms());
        seed_session_todos(
            &dir,
            &conv,
            &[
                ("1", "Done step", "completed", "h1"),
                ("2", "Active step", "in_progress", "h2"),
                ("3", "Queued step", "pending", "h3"),
            ],
        );
        let page = add_from_session(&dir, &conv, Some("Cancelable")).unwrap();
        let card_id = lane(&page, Lane::Doing)[0].id.clone();

        let page = act(&dir, &card_id, Act::Cancel).unwrap();
        let card = lane(&page, Lane::Todo)
            .iter()
            .find(|c| c.id == card_id)
            .expect("moved back to todo");
        assert_eq!(card.steps[0].status, "done");
        assert_eq!(card.steps[1].status, "skipped");
        assert_eq!(card.steps[2].status, "skipped");

        let sess = nyx_agent::todos_for(&conv);
        assert_eq!(sess[0].status, "completed");
        assert_eq!(sess[1].status, "cancelled");
        assert_eq!(sess[2].status, "cancelled");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slice2_unlinking_card_leaves_both_copies_intact() {
        let dir = temp_dir("s2-unlink");
        let _guard = nyx_agent::perm::ConfigGuard::set(&dir);
        let conv = format!("shell-s2-unlink-{}", nyx_core::now_ms());
        seed_session_todos(
            &dir,
            &conv,
            &[
                ("1", "One", "completed", "h1"),
                ("2", "Two", "completed", "h2"),
                ("3", "Three", "pending", "h3"),
                ("4", "Four", "pending", "h4"),
                ("5", "Five", "pending", "h5"),
            ],
        );
        let page = add_from_session(&dir, &conv, Some("Independent")).unwrap();
        let card_id = lane(&page, Lane::Todo)[0].id.clone();

        let page = act(&dir, &card_id, Act::Unlink).unwrap();
        let card = lane(&page, Lane::Todo)
            .iter()
            .find(|c| c.id == card_id)
            .unwrap();
        assert!(card.chat.is_none());
        assert_eq!(card.steps.len(), 5);
        assert_eq!(nyx_agent::todos_for(&conv).len(), 5);

        // Checking row 5 on the unlinked card no longer flips the session row.
        act(
            &dir,
            &card_id,
            Act::ToggleStep {
                index: 4,
                done: true,
            },
        )
        .unwrap();
        assert_eq!(nyx_agent::todos_for(&conv)[4].status, "pending");

        let page = act(
            &dir,
            &card_id,
            Act::Relink {
                chat: conv.clone(),
            },
        )
        .unwrap();
        let card = lane(&page, Lane::Todo)
            .iter()
            .find(|c| c.id == card_id)
            .unwrap();
        assert_eq!(card.chat.as_deref(), Some(conv.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn card_run_system_prompt_pins_title_and_acceptance_across_off_goal_turn() {
        let dir = temp_dir("card-pin-prompt");
        let _cfg = nyx_agent::perm::ConfigGuard::set(&dir);
        let conv = "chat-card-pin-1";
        let page = add(
            &dir,
            "Ship Order 0.1197 Slice 2",
            "Keep the agent on the card",
        )
        .unwrap();
        let card_id = lane(&page, Lane::Todo)[0].id.clone();
        change(&dir, |cards| {
            let i = find(cards, &card_id)?;
            let mut s1 = WorkStep::new("Pin active card", StepStatus::Doing);
            s1.done_when = "System prompt shows card title and acceptance".into();
            cards[i].steps = vec![s1];
            cards[i].thread_id = Some(conv.into());
            cards[i].run = true;
            Ok(())
        })
        .unwrap();

        let first = crate::agent::system_prompt_for(&dir, false, "", conv, false);
        assert!(first.contains("Card: Ship Order 0.1197 Slice 2"), "{first}");
        assert!(
            first.contains("Acceptance: System prompt shows card title and acceptance"),
            "{first}"
        );
        assert!(first.contains("Current step: Pin active card"), "{first}");

        let next_turn = crate::agent::system_prompt_for(&dir, false, "", conv, false);
        assert!(next_turn.contains("Card: Ship Order 0.1197 Slice 2"));
        assert!(next_turn.contains("immediately return to the current step"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn work_in_seeds_session_todos_from_card_steps() {
        let dir = temp_dir("work-in-seeds-todos");
        let conv = format!("chat-seed-{}", nyx_core::now_ms());
        let page = add(&dir, "Seeded Card", "").unwrap();
        let card_id = lane(&page, Lane::Todo)[0].id.clone();
        change(&dir, |cards| {
            let i = find(cards, &card_id)?;
            cards[i].steps = vec![
                WorkStep::new("Step 1", StepStatus::Planned),
                WorkStep::new("Step 2", StepStatus::Planned),
                WorkStep::new("Step 3", StepStatus::Planned),
            ];
            Ok(())
        })
        .unwrap();

        let _work = work_in(&dir, &card_id, Some(&conv)).unwrap();
        let todos = nyx_agent::todos_for(&conv);
        assert_eq!(todos.len(), 3, "{todos:?}");
        assert_eq!(todos[0].content, "Step 1");
        assert_eq!(todos[0].status, "in_progress");
        assert_eq!(todos[1].status, "pending");
        assert_eq!(todos[2].status, "pending");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_run_plan_is_idempotent_and_keyed_by_plan_id() {
        let dir = temp_dir("upsert-plan-id");
        let mut meta = nyx_core::wire::PlanMeta::new(
            "chat-main",
            "run-1",
            nyx_core::wire::PlanOrigin::Nyx,
            Some(nyx_core::wire::PlanTrigger::Background),
        );
        let rows = vec![
            ("hardware read".into(), "completed".into(), None),
            ("settings fit".into(), "in_progress".into(), None),
        ];
        let first = upsert_run_plan(&dir, &meta, &rows).unwrap().expect("card");
        meta.board_card_id = Some(first.clone());
        let second = upsert_run_plan(&dir, &meta, &rows).unwrap().expect("same");
        assert_eq!(first, second);
        let cards = raw(&dir);
        let matches: Vec<_> = cards
            .iter()
            .filter(|c| c.plan_id.as_deref() == Some(meta.plan_id.as_str()))
            .collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].origin, Some(WorkOrigin::Agent));
        assert_eq!(matches[0].status, BoardStatus::InProgress);

        // A second plan in the same conversation gets its own card.
        let other = nyx_core::wire::PlanMeta::new(
            "chat-main",
            "run-2",
            nyx_core::wire::PlanOrigin::Nyx,
            Some(nyx_core::wire::PlanTrigger::FollowUp),
        );
        let other_id = upsert_run_plan(&dir, &other, &rows).unwrap().expect("other");
        assert_ne!(first, other_id);
        let cards = raw(&dir);
        assert_eq!(
            cards
                .iter()
                .filter(|c| c.thread_id.as_deref() == Some("chat-main"))
                .count(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_run_plan_does_not_recreate_dismissed_card() {
        let dir = temp_dir("upsert-no-recreate");
        let meta = nyx_core::wire::PlanMeta::new(
            "chat-x",
            "run-x",
            nyx_core::wire::PlanOrigin::LegacyUnknown,
            Some(nyx_core::wire::PlanTrigger::Migration),
        );
        let rows = vec![("legacy step".into(), "completed".into(), None)];
        let id = upsert_run_plan(&dir, &meta, &rows).unwrap().expect("card");
        change(&dir, |cards| {
            let i = find(cards, &id)?;
            cards[i].status = BoardStatus::Dismissed;
            Ok(())
        })
        .unwrap();
        let again = upsert_run_plan(&dir, &meta, &rows).unwrap();
        assert_eq!(again, None);
        let raw_cards = raw(&dir);
        assert_eq!(
            raw_cards
                .iter()
                .filter(|c| c.plan_id.as_deref() == Some(meta.plan_id.as_str())
                    && c.status != BoardStatus::Dismissed)
                .count(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
