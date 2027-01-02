//! The Routines list on the Automations page (script-first runtime, phase
//! 6): each saved routine with what starts it, its steps, whether its change
//! steps are allowed, whether it is on, and its runs and model calls. Allow,
//! Undo and Run now come from the person's click here.

use std::path::Path;

use nyx_agent::harness::UndoAsk;
use nyx_agent::routine_consent::{self, Standing};
use nyx_agent::routine_fix;
use nyx_agent::routine_log;
use nyx_agent::routine_triggers::{self, Start};
use nyx_core::routine::{Routine, Trigger};
use serde::Serialize;
use serde_json::Map;

use crate::automations::RunResult;
use crate::scheduler::Route;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    /// Every step only reads: nothing to allow.
    ReadOnly,
    Allowed,
    /// Allowed once, but the routine changed since.
    Edited,
    NotAllowed,
}

impl From<Standing> for Consent {
    fn from(s: Standing) -> Self {
        match s {
            Standing::ReadOnly => Self::ReadOnly,
            Standing::Allowed => Self::Allowed,
            Standing::Edited => Self::Edited,
            Standing::NotAllowed => Self::NotAllowed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub name: String,
    pub about: String,
    /// `daily 09:00`, `webhook deploys`, `new *.csv in /home/user/in`, `chat`.
    pub triggers: Vec<String>,
    pub steps: usize,
    /// The change steps, as `id: tool`.
    pub changes: Vec<String>,
    /// The same steps with their arguments, as `id: tool {...}`: what the
    /// Allow dialog shows.
    pub change_details: Vec<String>,
    /// [`routine_consent::consent_hash`] of the routine as listed. Allow
    /// sends it back, so a routine edited after the list isn't allowed.
    pub hash: Option<String>,
    /// `None` when the routine doesn't load.
    pub consent: Option<Consent>,
    pub on: bool,
    pub runs: u32,
    pub model_calls: u32,
    pub last_at_ms: Option<u64>,
    pub last_ok: Option<bool>,
    pub last_line: Option<String>,
    /// Why the routine can't run; empty when it can.
    pub problems: Vec<String>,
    /// A fix from a repair that kept working, ready to apply.
    pub fix: Option<FixRow>,
    /// Synced owner device id, when routines sync is opted in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_device_id: Option<String>,
    /// Display name for the owner when known from the fleet card list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_device_name: Option<String>,
    /// True when this computer may execute the routine.
    pub runs_here: bool,
    /// True when this device has a pending ownership claim waiting on the owner.
    pub ownership_pending: bool,
    /// Set on a read-only copy of a job that lives on another computer:
    /// `routine` or `automation`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_kind: Option<&'static str>,
    /// Tells remote copies apart when two share a name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixRow {
    pub step: String,
    /// The step's arguments now and with the fix, as JSON.
    pub before: String,
    pub after: String,
    /// Runs the repair worked in.
    pub seen: usize,
}

fn fix_row(config_dir: &Path, r: &Routine) -> Option<FixRow> {
    let p = routine_fix::proposal(config_dir, r)?;
    Some(FixRow {
        step: p.step,
        before: serde_json::Value::Object(p.before).to_string(),
        after: serde_json::Value::Object(p.after).to_string(),
        seen: p.seen,
    })
}

fn trigger_label(t: &Trigger) -> String {
    match t {
        Trigger::Timer(timer) => String::from(*timer),
        Trigger::Webhook(hook) => format!("webhook {hook}"),
        Trigger::File { folder, glob } => format!("new {glob} in {folder}"),
        Trigger::Chat => "chat".into(),
    }
}

/// This computer's routines, then read-only copies of jobs on other ones.
pub fn rows(config_dir: &Path) -> Vec<Row> {
    let mut out = local_rows(config_dir);
    out.extend(remote_rows(config_dir));
    out
}

/// Only the routines saved on this computer.
pub fn local_rows(config_dir: &Path) -> Vec<Row> {
    let stats = routine_log::stats(config_dir);
    routine_triggers::all(config_dir)
        .into_iter()
        .map(|(dir, loaded)| {
            let folder = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let fix = loaded.as_ref().ok().and_then(|r| fix_row(config_dir, r));
            let change_steps = loaded
                .as_ref()
                .map(|r| routine_consent::shown_steps(config_dir, r))
                .unwrap_or_default();
            let changes = change_steps
                .iter()
                .map(|c| format!("{}: {}", c.id, c.tool))
                .collect();
            let mut change_details: Vec<String> = change_steps
                .iter()
                .map(|c| format!("{}: {} {}", c.id, c.tool, c.what))
                .collect();
            // Timer runs and Run now fill from the defaults, so show them.
            if let Ok(r) = &loaded {
                let defaults: serde_json::Map<String, serde_json::Value> = r
                    .inputs
                    .iter()
                    .filter_map(|(k, i)| Some((k.clone(), i.default.clone()?)))
                    .collect();
                if !change_steps.is_empty() && !defaults.is_empty() {
                    change_details.push(format!(
                        "inputs unless a run sets them: {}",
                        serde_json::Value::Object(defaults)
                    ));
                }
            }
            let (name, about, triggers, steps, consent, hash, problems) = match &loaded {
                Ok(r) => (
                    r.name.clone(),
                    r.about.clone(),
                    r.triggers.iter().map(trigger_label).collect(),
                    r.steps.len(),
                    Some(routine_consent::standing(config_dir, r).into()),
                    Some(routine_consent::consent_hash(config_dir, r)),
                    Vec::new(),
                ),
                Err(problems) => (
                    folder,
                    String::new(),
                    Vec::new(),
                    0,
                    None,
                    None,
                    problems.clone(),
                ),
            };
            let s = stats.get(&name).cloned().unwrap_or_default();
            let owner = nyx_core::mesh_collections::routine_owner_meta(config_dir, &name);
            let owner_device_id = owner.as_ref().map(|o| o.owner_device_id.clone());
            let owner_device_name = owner_device_id
                .as_ref()
                .and_then(|id| fleet_peer_name(config_dir, id));
            let runs_here =
                nyx_core::mesh_collections::local_device_may_run_routine(config_dir, &name);
            // While another computer owns it, a waiting claim is this one's.
            let ownership_pending =
                !runs_here && owner.as_ref().is_some_and(|o| !o.pending_owner.is_empty());
            Row {
                on: routine_triggers::is_on(config_dir, &name),
                runs: s.runs,
                model_calls: s.model_calls,
                last_at_ms: s.last.as_ref().map(|l| l.at_ms),
                last_ok: s.last.as_ref().map(|l| l.ok),
                last_line: s.last.map(|l| l.line),
                name,
                about,
                triggers,
                steps,
                changes,
                change_details,
                hash,
                consent,
                problems,
                fix,
                owner_device_id,
                owner_device_name,
                runs_here,
                ownership_pending,
                remote_kind: None,
                remote_id: None,
            }
        })
        .collect()
}

fn remote_trigger_label(label: &str) -> String {
    if let Some(timer) = label.strip_prefix("timer:") {
        timer.to_string()
    } else if let Some(glob) = label.strip_prefix("file:") {
        format!("new {glob}")
    } else {
        label.to_string()
    }
}

fn remote_rows(config_dir: &Path) -> Vec<Row> {
    use nyx_core::mesh_collections as mesh;
    let row =
        |kind: &'static str, id: String, name, about, triggers, steps, on, owner: String| Row {
            name,
            about,
            triggers,
            steps,
            changes: Vec::new(),
            change_details: Vec::new(),
            hash: None,
            consent: None,
            on,
            runs: 0,
            model_calls: 0,
            last_at_ms: None,
            last_ok: None,
            last_line: None,
            problems: Vec::new(),
            fix: None,
            owner_device_name: fleet_peer_name(config_dir, &owner),
            owner_device_id: Some(owner),
            runs_here: false,
            ownership_pending: false,
            remote_kind: Some(kind),
            remote_id: Some(format!("{kind}:{id}")),
        };
    // A copy this computer owns is what is left of a job removed here.
    let routines = mesh::remote_routines(config_dir)
        .into_iter()
        .filter(|r| !mesh::local_device_may_run_routine(config_dir, &r.name))
        .map(|r| {
            let triggers = r
                .trigger_labels
                .iter()
                .map(|t| remote_trigger_label(t))
                .collect();
            let steps = r.portable_steps.len();
            row(
                "routine",
                r.name.clone(),
                r.name,
                r.about,
                triggers,
                steps,
                true,
                r.owner_device_id,
            )
        });
    let automations = mesh::remote_automations(config_dir)
        .into_iter()
        .filter(|a| !mesh::local_device_may_run_automation(config_dir, &a.id))
        .map(|a| {
            let when = match a.schedule.as_str() {
                "heartbeat" => "repeating".to_string(),
                "once" => "once".to_string(),
                other => format!("{other} {}", a.time).trim().to_string(),
            };
            let triggers = if when.is_empty() {
                Vec::new()
            } else {
                vec![when]
            };
            let name = if a.name.trim().is_empty() {
                a.id.clone()
            } else {
                a.name
            };
            row(
                "automation",
                a.id,
                name,
                a.instructions,
                triggers,
                0,
                a.enabled,
                a.owner_device_id,
            )
        });
    routines.chain(automations).collect()
}

fn fleet_peer_name(config_dir: &Path, device_id: &str) -> Option<String> {
    let hosted = nyx_core::load_hub_state(&config_dir.join("hub-state.json")).and_then(|st| {
        if st.device_id == device_id {
            return Some(st.device_name);
        }
        st.fleet
            .into_iter()
            .find(|c| c.id == device_id)
            .map(|c| c.name)
            .or_else(|| {
                st.peers
                    .into_iter()
                    .find(|p| p.id == device_id)
                    .map(|p| p.name)
            })
    });
    hosted
        .or_else(|| {
            nyx_core::fleet_reconnect::load_peers(config_dir)
                .into_iter()
                .find(|p| p.hub_id == device_id)
                .map(|p| p.hub_name)
        })
        .filter(|name| !name.trim().is_empty())
}

fn find(config_dir: &Path, name: &str) -> Result<(std::path::PathBuf, Routine), String> {
    routine_triggers::routines(config_dir)
        .into_iter()
        .find(|(_, r)| r.name == name)
        .ok_or_else(|| format!("No routine named {name}"))
}

/// Allows routine `name`'s change steps as the person saw them: `hash` is
/// the routine's hash from the row they clicked. A routine saved again since
/// then isn't allowed, since they haven't seen its new steps.
pub fn allow(config_dir: &Path, name: &str, hash: &str) -> Result<(), String> {
    let (_, r) = find(config_dir, name)?;
    routine_consent::grant_seen(config_dir, &r, hash, nyx_core::now_ms())
}

pub fn revoke(config_dir: &Path, name: &str) -> Result<(), String> {
    routine_consent::revoke(config_dir, name).map(|_| ())
}

/// Undoes the newest saved change to routine `name`, from the person's click.
pub fn undo(config_dir: &Path, name: &str) -> Result<String, String> {
    nyx_agent::routine_draft::undo(config_dir, name, UndoAsk::from_click())
}

/// Applies routine `name`'s offered fix, from the person's click.
pub fn apply_fix(config_dir: &Path, name: &str) -> Result<String, String> {
    routine_fix::apply(config_dir, name)
}

pub fn dismiss_fix(config_dir: &Path, name: &str) -> Result<(), String> {
    routine_fix::dismiss(config_dir, name)
}

/// Runs routine `name` now, as a trigger would, with its inputs' defaults.
pub fn run_now(
    config_dir: &Path,
    name: &str,
    route: &dyn Fn() -> Result<Route, String>,
) -> Result<RunResult, String> {
    run_now_in(config_dir, name, None, route)
}

pub(crate) fn run_now_in(
    config_dir: &Path,
    name: &str,
    fallback_workspace: Option<&Path>,
    route: &dyn Fn() -> Result<Route, String>,
) -> Result<RunResult, String> {
    let (dir, routine) = find(config_dir, name)?;
    let start = Start {
        name: routine.name.clone(),
        dir,
        routine,
        inputs: Map::new(),
        why: "run now".into(),
    };
    Ok(crate::routine_runs::run_in(
        config_dir,
        &start,
        fallback_workspace,
        None,
        route,
    ))
}

#[cfg(test)]
#[path = "routines_page_tests.rs"]
mod tests;
