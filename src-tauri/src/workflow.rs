//! Tauri commands for a card's gated workflow ([`nyx_core::workflow`]):
//! the shipped workflows, putting one on a card, moving it on, running the
//! current step's check, and reading the steps with their proof and the
//! card's log. A check runs off the board lock (a command or a review can take
//! minutes), and its result is recorded only if the step is still the one the
//! workflow is on.

use std::collections::BTreeMap;
use std::path::Path;

use nyx_agent::board_github::LiveGithub;
use nyx_agent::harness::GateOutcome;
use nyx_agent::web_origin;
use nyx_agent::workflow_gate::{self as wg, GateCtx, GateRun, Who};
use nyx_agent::workflow_store;
use nyx_core::work_file::read_board;
use nyx_core::work_item::append_work_log;
use nyx_core::work_run::work_dir;
use nyx_core::workflow::checkin::{self, CheckIn};
use nyx_core::workflow::{self as wf, CardWorkflow, Gate, Outcome, Proof, Template};
use nyx_core::{BoardCard, WorkLogEvent, WorkStep};
use serde::Serialize;

use crate::workboard;

/// A shipped workflow, as the picker shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateView {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub vars: Vec<String>,
    pub steps: Vec<String>,
}

/// A card's workflow: its steps with their checks and proof, the step it is
/// on, and the newest lines of the card's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pipeline {
    pub id: String,
    pub workflow: Option<CardWorkflow>,
    pub steps: Vec<WorkStep>,
    pub current: Option<usize>,
    pub log: Vec<WorkLogEvent>,
}

/// What running a check came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckEnd {
    Advanced,
    Finished,
    Retry,
    Blocked,
    /// Waits for your yes.
    Parked,
    /// Not checked yet (CI still running); no attempt counted.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    pub end: CheckEnd,
    pub message: String,
    /// What the workflow says about a pass, a fail or a block, in the active
    /// personality's voice. None when the check parked or is still waiting.
    pub check_in: Option<String>,
    pub pipeline: Pipeline,
}

/// The shipped workflows that pass the hard-class lock (all of them; a test
/// holds that), with your saved ones on top.
pub fn templates(config_dir: &Path) -> Vec<Template> {
    workflow_store::load(config_dir)
        .0
        .into_iter()
        .map(|l| l.template)
        .collect()
}

fn template(config_dir: &Path, id: &str) -> Result<Template, String> {
    workflow_store::find(config_dir, id).ok_or_else(|| format!("There is no workflow called {id}."))
}

/// A Blocked workflow goes to Pulse's needs-you list, through the feed every
/// failed run already uses.
fn post_blocked(config_dir: &Path, id: &str, title: &str, text: &str, now: u64) {
    let mut card =
        nyx_core::update_feed::automation_failed_card(&format!("workflow:{id}"), title, text, now);
    card.action = Some(nyx_core::update_feed::UpdateAction::OpenWorkboard);
    let _ = crate::pulse::edit_cards(config_dir, &mut |cards| {
        usize::from(nyx_core::post_update(cards, card.clone()))
    });
}

fn cards(config_dir: &Path) -> Result<Vec<BoardCard>, String> {
    read_board(&workboard::path(config_dir))
}

fn card<'a>(cards: &'a [BoardCard], id: &str) -> Result<&'a BoardCard, String> {
    cards
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| "That card is gone.".to_string())
}

pub fn pipeline(config_dir: &Path, id: &str) -> Result<Pipeline, String> {
    let cards = cards(config_dir)?;
    let c = card(&cards, id)?;
    Ok(Pipeline {
        id: c.id.clone(),
        workflow: c.workflow.clone(),
        steps: c.steps.clone(),
        current: c.workflow.as_ref().and(wf::current(c)),
        log: workboard::log_tail(config_dir, id),
    })
}

fn log(config_dir: &Path, id: &str, now: u64, kind: &str, text: &str) {
    let _ = append_work_log(&work_dir(config_dir), id, now, kind, text);
}

pub fn attach(
    config_dir: &Path,
    id: &str,
    template_id: &str,
    vars: &BTreeMap<String, String>,
    now: u64,
) -> Result<Pipeline, String> {
    let t = template(config_dir, template_id)?;
    workboard::change(config_dir, |cards| wf::attach(cards, id, &t, vars, now))?;
    log(
        config_dir,
        id,
        now,
        "workflow",
        &format!("Started the {} workflow", t.name),
    );
    pipeline(config_dir, id)
}

pub fn advance(config_dir: &Path, id: &str, now: u64) -> Result<Pipeline, String> {
    let (n, _) = workboard::change(config_dir, |cards| wf::advance(cards, id, now))?;
    let step = pipeline(config_dir, id)?
        .steps
        .get(n)
        .map(|s| s.text.clone());
    log(
        config_dir,
        id,
        now,
        "workflow",
        &format!("On {}", step.unwrap_or_default()),
    );
    pipeline(config_dir, id)
}

/// Run finished step `step` again: it re-opens with no tries and must pass
/// its check again.
pub fn redo(config_dir: &Path, id: &str, step: usize, now: u64) -> Result<Pipeline, String> {
    workboard::change(config_dir, |cards| wf::redo(cards, id, step, now))?;
    let text = pipeline(config_dir, id)?
        .steps
        .get(step)
        .map(|s| s.text.clone())
        .unwrap_or_default();
    log(
        config_dir,
        id,
        now,
        "workflow",
        &format!("Running {text} again"),
    );
    pipeline(config_dir, id)
}

/// The step a check runs for, read once from the board.
struct Job {
    title: String,
    step: usize,
    name: String,
    done_when: String,
    gate: Gate,
    doer: Who,
    work: String,
}

fn job(config_dir: &Path, id: &str, now: u64) -> Result<Job, String> {
    let cards = cards(config_dir)?;
    let c = card(&cards, id)?;
    let step = wf::current(c).ok_or_else(|| "Every step is done.".to_string())?;
    let gate = wf::ready(c, step, now)?;
    let vars = c
        .workflow
        .as_ref()
        .map(|w| w.vars.clone())
        .unwrap_or_default();
    let s = &c.steps[step];
    let cp = c.checkpoint.clone().unwrap_or_default();
    let turns = match (&gate, c.thread_id.as_deref()) {
        (Gate::Reviewer { .. }, Some(chat)) => crate::history::saved(config_dir, chat)
            .map(|info| wg::doer_turns(&info))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let written = [c.result.trim(), c.report.trim()]
        .into_iter()
        .find(|t| !t.is_empty())
        .unwrap_or("");
    let work = if turns.is_empty() {
        let text = if written.is_empty() {
            cp.next.trim()
        } else {
            written
        };
        let text = if text.is_empty() {
            "(nothing written on the card yet)"
        } else {
            text
        };
        text.chars().take(4000).collect()
    } else {
        reviewed_work(c, step, &turns, &cp.refs, written)
    };
    Ok(Job {
        title: c.title.clone(),
        step,
        name: s.text.clone(),
        done_when: s.done_when.clone(),
        gate: gate.with_vars(&vars)?,
        doer: Who {
            session: cp.session,
            model: cp.model,
        },
        work,
    })
}

/// Most characters of one reply, and of the whole text, a reviewer reads.
const REPLY_CHARS: usize = 12_000;
const EARLIER_CHARS: usize = 4_000;
const WORK_CHARS: usize = 24_000;
const FILES_SHOWN: usize = 40;

/// `text` in at most `max` characters, keeping its start and its end.
fn clip(text: &str, max: usize) -> String {
    let len = text.chars().count();
    if len <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(len - half).collect();
    format!("{head}\n[...]\n{tail}")
}

/// What the reviewer reads of the doer's turns: this step's newest reply,
/// the files changed so far, the try before it, and each earlier step's
/// reply (a build is checked against its plan).
fn reviewed_work(
    c: &BoardCard,
    step: usize,
    turns: &[wg::DoerTurn],
    refs: &[String],
    written: &str,
) -> String {
    let said = |t: &wg::DoerTurn| t.replies.join("\n\n");
    let mut mine = turns.iter().rev().filter(|t| t.step == step);
    let mut parts = Vec::new();
    match mine.next().map(said).filter(|t| !t.is_empty()) {
        Some(text) => parts.push(format!(
            "What the doer wrote for this step:\n{}",
            clip(&text, REPLY_CHARS)
        )),
        None => parts.push("The doer wrote nothing for this step.".to_string()),
    }
    let mut files: Vec<&str> = Vec::new();
    let edited = turns
        .iter()
        .rev()
        .filter(|t| t.step <= step)
        .flat_map(|t| &t.files);
    for f in refs.iter().chain(edited) {
        if !files.contains(&f.as_str()) {
            files.push(f);
        }
    }
    if !files.is_empty() {
        let mut list: Vec<String> = files
            .iter()
            .take(FILES_SHOWN)
            .map(|f| format!("- {f}"))
            .collect();
        if files.len() > FILES_SHOWN {
            list.push(format!("- and {} more", files.len() - FILES_SHOWN));
        }
        parts.push(format!("Files changed:\n{}", list.join("\n")));
    }
    if !written.is_empty() {
        parts.push(format!("On the card:\n{}", clip(written, EARLIER_CHARS)));
    }
    if let Some(text) = mine.next().map(said).filter(|t| !t.is_empty()) {
        parts.push(format!("Its earlier try:\n{}", clip(&text, EARLIER_CHARS)));
    }
    for (i, s) in c.steps.iter().enumerate().take(step) {
        let last = turns.iter().rev().find(|t| t.step == i).map(said);
        if let Some(text) = last.filter(|t| !t.is_empty()) {
            parts.push(format!(
                "Earlier step, {}:\n{}",
                s.text,
                clip(&text, EARLIER_CHARS)
            ));
        }
    }
    clip(&parts.join("\n\n"), WORK_CHARS)
}

/// The proof a check came to, or how it stopped short of one.
enum Ran {
    Proof(Proof),
    Park(String),
    Wait(String),
}

/// A second model reads the step in its own fresh session: never the doer's
/// session or model.
fn review(
    state: &crate::ShellState,
    id: &str,
    j: &Job,
    ask: &str,
    wanted: &str,
    now: u64,
) -> Result<Ran, String> {
    let settings = crate::current(state);
    let route = crate::route(
        &settings,
        crate::agent::SessionMode::Chat,
        &state.config_dir,
    )?;
    let reviewer = Who {
        session: nyx_agent::scratch::shell_id(true, &format!("review-{id}-{now}")),
        model: wg::reviewer_model(&j.doer.model, wanted)?,
    };
    wg::reviewer_check(&j.doer, &reviewer)?;
    let _config = nyx_agent::perm::ConfigGuard::set(&state.config_dir);
    let done = crate::bg_runs::ask_once(
        route.client,
        &reviewer.model,
        route.workspace,
        reviewer.session.clone(),
        wg::review_prompt(&j.title, &j.name, &j.done_when, ask, &j.work),
        nyx_agent::CancelToken::new(),
        web_origin::card_origin(&state.config_dir, id),
    );
    let _ = nyx_agent::delete_session(&done.session_id);
    if done.text.trim().is_empty() {
        return Ok(Ran::Wait(if done.error.is_empty() {
            "the reviewer sent nothing back".into()
        } else {
            done.error
        }));
    }
    Ok(Ran::Proof(wg::parse_review(&done.text, &reviewer.model)))
}

/// A reviewer for a step: its ask and the model the gate names.
type Review<'a> = &'a dyn Fn(&Job, &str, &str) -> Result<Ran, String>;

/// Run card `id`'s current check, commands and paths in `workspace`. `answer`
/// is your yes or no to a person's check; with none, it parks. A risky
/// command runs on its rail and waits for no one.
fn run_check(
    config_dir: &Path,
    workspace: &Path,
    id: &str,
    answer: Option<bool>,
    now: u64,
    review: Review,
) -> Result<CheckView, String> {
    let j = job(config_dir, id, now)?;
    let ran = match &j.gate {
        Gate::Human { ask } => {
            let out = wg::resolve_human(ask, answer);
            match (wg::human_proof(&out), out) {
                (Some(p), _) => Ran::Proof(p),
                (None, GateOutcome::Park { reason, .. }) => Ran::Park(reason),
                (None, _) => Ran::Park(ask.clone()),
            }
        }
        Gate::Reviewer { ask, model } => review(&j, ask, model)?,
        gate => {
            let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
            let ctx = GateCtx {
                cwd: workspace,
                github: &LiveGithub,
            };
            match wg::run_gate(&j.name, gate, &ctx) {
                GateRun::Done(p) => Ran::Proof(p),
                GateRun::Wait { reason } => Ran::Wait(reason),
                GateRun::Refused(e) => return Err(e),
            }
        }
    };
    let (end, message, said) = match ran {
        Ran::Park(reason) => {
            workboard::change(config_dir, |cards| wf::park(cards, id, j.step, now))?;
            (CheckEnd::Parked, reason, None)
        }
        Ran::Wait(reason) => (CheckEnd::Waiting, reason, None),
        Ran::Proof(p) => {
            let shown = p.clone().clean();
            let line = wf::log_text(&j.name, &shown);
            let reason = shown.reason;
            let ((out, reset), _) = workboard::change(config_dir, |cards| {
                wf::record_with_invalidation(cards, id, j.step, p, now)
            })?;
            log(config_dir, id, now, wf::LOG_KIND, &line);
            if let Some(reset_line) = wf::reset_text(&j.name, &reset) {
                log(config_dir, id, now, wf::LOG_KIND, &reset_line);
            }
            let end = match out {
                Outcome::Advanced { .. } => CheckEnd::Advanced,
                Outcome::Finished => CheckEnd::Finished,
                Outcome::Retry { .. } => CheckEnd::Retry,
                Outcome::Blocked => CheckEnd::Blocked,
            };
            (end, line, Some((out, reason)))
        }
    };
    let pipeline = pipeline(config_dir, id)?;
    let check_in = said.map(|(out, reason)| {
        let step = j.name.clone();
        let c = match out {
            Outcome::Advanced { next } => CheckIn::Passed {
                step,
                next: pipeline.steps.get(next).map(|s| s.text.clone()),
            },
            Outcome::Finished => CheckIn::Passed { step, next: None },
            Outcome::Retry { attempt, .. } => CheckIn::Failed {
                step,
                reason,
                attempt,
                max: pipeline.workflow.as_ref().map_or(0, |w| w.retry_max),
            },
            Outcome::Blocked => CheckIn::Blocked { step, reason },
        };
        let text = checkin::voiced(&c, Some(&nyx_core::personality::nyx()));
        if out == Outcome::Blocked {
            post_blocked(config_dir, id, &j.title, &text, now);
        }
        text
    });
    Ok(CheckView {
        end,
        message,
        check_in,
        pipeline,
    })
}

#[tauri::command]
pub(crate) async fn workflow_templates(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<Vec<TemplateView>, String> {
    Ok(templates(&state.config_dir)
        .into_iter()
        .map(|t| TemplateView {
            steps: t.steps.iter().map(|s| s.name.clone()).collect(),
            id: t.id,
            name: t.name,
            summary: t.summary,
            vars: t.vars,
        })
        .collect())
}

#[tauri::command]
pub(crate) async fn workflow_attach(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
    template: String,
    vars: BTreeMap<String, String>,
) -> Result<Pipeline, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || attach(&dir, &id, &template, &vars, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn workflow_advance(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
) -> Result<Pipeline, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || advance(&dir, &id, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn workflow_redo(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
    step: usize,
) -> Result<Pipeline, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || redo(&dir, &id, step, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn workflow_run_gate(
    app: tauri::AppHandle,
    id: String,
    answer: Option<bool>,
) -> Result<CheckView, String> {
    crate::off_main(move || {
        use tauri::Manager;
        let state = app.state::<crate::ShellState>();
        let now = nyx_core::now_ms();
        let workspace = crate::agent::workspace_for(&crate::current(&state).workspace);
        let review = |j: &Job, ask: &str, model: &str| review(&state, &id, j, ask, model, now);
        run_check(&state.config_dir, &workspace, &id, answer, now, &review)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn workflow_pipeline(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
) -> Result<Pipeline, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || pipeline(&dir, &id)).await?
}

#[cfg(desktop)]
pub(crate) mod drive;

#[cfg(test)]
mod tests;
