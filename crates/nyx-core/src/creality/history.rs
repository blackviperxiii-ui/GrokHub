//! The prints a printer remembers: how each ended, what filament it used, and
//! the sliced file it ran.
//!
//! Moonraker lists its jobs over HTTP and keeps the slicer's own numbers with
//! each one. Stock Creality OS answers `reqHistory` on its WebSocket with less:
//! whether a print finished, but not why one didn't. Nothing here writes to a
//! printer.

use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cfs::Cfs;
use super::telemetry::{base_name, num};
use super::{
    http, moonraker, stock, Bucket, JobFacts, JobState, Link, Snapshot, Target, Telemetry,
};

/// How many jobs one read asks for, newest first.
const JOBS: usize = 50;
/// The largest sliced file copied from a printer.
const MAX_FILE: u64 = 1024 * 1024 * 1024;
/// 1.75 mm filament, in square millimeters.
const STRAND: f64 = std::f64::consts::PI * 0.875 * 0.875;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobEnd {
    /// Still on the printer.
    Running,
    Finished,
    /// Someone cancelled it.
    Stopped,
    /// A fault, a shutdown or a lost connection ended it.
    Failed,
    /// It didn't finish, and the printer doesn't say why.
    Unfinished,
}

/// Where a weight comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GramsFrom {
    /// The slicer's weight for the whole job.
    Slicer,
    /// The slicer's weight, cut to the share of the filament that was fed.
    Share,
    /// Worked out from the length fed and the material's density.
    Length,
}

/// One slicer filament a job used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUse {
    /// The slicer's filament number, from 0.
    pub tool: u8,
    pub material: Option<String>,
    /// `#rrggbb`.
    pub color: Option<String>,
    pub grams: Option<f32>,
    pub from: GramsFrom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PastJob {
    /// Stays the same between reads: which list it came from, the printer's
    /// own number for it, and when it started.
    pub key: String,
    /// The sliced file, as this printer's list names it.
    pub file: String,
    pub name: String,
    pub end: JobEnd,
    /// Why it didn't finish, when the printer says.
    pub cause: Option<String>,
    /// Seconds since the Unix epoch, by the printer's clock.
    pub started: u64,
    pub ended: Option<u64>,
    pub print_secs: Option<u64>,
    /// Empty when the printer doesn't say how much each filament gave.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<ToolUse>,
    /// The exact file is still there and can be copied from the printer.
    pub file_kept: bool,
    pub bytes: Option<u64>,
}

/// Everything the printer has counted since its list began.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub jobs: u64,
    pub print_secs: u64,
    pub filament_mm: f64,
}

/// One read of a printer's jobs and loaded spools.
#[derive(Debug, Clone, PartialEq)]
pub struct PrinterLog {
    pub cfs: Option<Cfs>,
    /// Newest first.
    pub jobs: Vec<PastJob>,
    pub totals: Option<Totals>,
    /// The printer has a single place to feed from. False also when a printer
    /// that can have a CFS didn't answer about it.
    pub one_feed: bool,
}

/// Read a network printer's jobs. A USB printer's port is never opened: that
/// can restart a board that is printing.
pub fn printer_log(target: &Target) -> Result<PrinterLog, String> {
    let Link::Lan { ip, ports } = &target.link else {
        return Err("A printer on USB keeps no job history Nyx can read.".into());
    };
    let Snapshot {
        fingerprint,
        telemetry,
        cfs,
    } = super::snapshot(target)?;
    if !matches!(fingerprint.bucket, Bucket::Moonraker | Bucket::CrealityOs) {
        return Err(format!(
            "{} keeps no job history Nyx can read.",
            fingerprint.bucket.label()
        ));
    }
    let key = target.key.as_deref();
    let mut jobs = Vec::new();
    let mut totals = None;
    let mut answered = false;
    if fingerprint.bucket == Bucket::Moonraker {
        if let Some(list) = moonraker::history(*ip, ports.moonraker, key, JOBS) {
            answered = true;
            jobs = list.iter().filter_map(from_moonraker).collect();
            totals = moonraker::totals(*ip, ports.moonraker, key)
                .as_ref()
                .and_then(moonraker_totals);
        }
    }
    if jobs.is_empty() && fingerprint.creality_ws {
        if let Some(heard) = stock::Session::open(*ip, ports.stock)
            .ok()
            .and_then(|mut ws| ws.history())
        {
            answered = true;
            // With Moonraker on the printer too, its file server has the file.
            let root = (fingerprint.bucket == Bucket::Moonraker)
                .then(|| moonraker::gcode_root(*ip, ports.moonraker, key))
                .flatten();
            jobs = heard
                .jobs
                .iter()
                .filter_map(|j| from_stock(j, &heard.files, root.as_deref()))
                .take(JOBS)
                .collect();
            totals = stock_totals(&heard.totals).or(totals);
        }
    }
    if !answered {
        return Err("The printer didn't send its job history.".into());
    }
    jobs.sort_by_key(|j| std::cmp::Reverse(j.started));
    if let Some(newest) = jobs.first_mut() {
        settle(newest, &telemetry);
    }
    let one_feed = match &cfs {
        Some(cfs) => cfs.feed_slots().next().is_none(),
        None => !fingerprint.creality_ws,
    };
    Ok(PrinterLog {
        cfs,
        jobs,
        totals,
        one_feed,
    })
}

/// One finished job by its key, however old. Only Moonraker finds jobs by
/// number.
pub(crate) fn past_job(target: &Target, key: &str) -> Option<PastJob> {
    let Link::Lan { ip, ports } = &target.link else {
        return None;
    };
    let id = key.strip_prefix("moonraker:")?.split(':').next()?;
    let job = moonraker::past_job(*ip, ports.moonraker, target.key.as_deref(), id)?;
    from_moonraker(&job).filter(|j| j.key == key)
}

/// Tell the job on the printer now from one that ended, and add the fault the
/// printer still shows for the one that just did.
fn settle(newest: &mut PastJob, now: &Telemetry) {
    let same = now.file.as_deref().is_none_or(|f| f == newest.name);
    match newest.end {
        // A fault hides whether a print is paused under it. A print still on
        // the printer has no print time in the list yet.
        JobEnd::Unfinished
            if same
                && (now.state.busy()
                    || (matches!(now.state, JobState::Unknown | JobState::Error)
                        && newest.print_secs.unwrap_or(0) == 0)) =>
        {
            newest.end = JobEnd::Running;
        }
        JobEnd::Failed | JobEnd::Unfinished if same && now.file.is_some() => {
            let Some(message) = now.message.as_deref().map(plain).filter(|m| !m.is_empty()) else {
                return;
            };
            newest.cause = Some(match newest.cause.take() {
                Some(cause) => format!("{cause} The printer says: {message}"),
                None => format!("The printer says: {message}"),
            });
        }
        _ => {}
    }
    if newest.end == JobEnd::Running {
        newest.ended = None;
        newest.cause = None;
    }
}

/// A printer's own words on one line.
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect::<String>()
        .trim()
        .to_string()
}

fn from_moonraker(job: &Value) -> Option<PastJob> {
    let id = job.get("job_id")?.as_str()?;
    let file = job.get("filename")?.as_str()?.to_string();
    let started = seconds(job.get("start_time")?)?;
    let (end, cause) = match job.get("status").and_then(Value::as_str).unwrap_or("") {
        "in_progress" => (JobEnd::Running, None),
        "completed" => (JobEnd::Finished, None),
        "cancelled" => (JobEnd::Stopped, Some("It was cancelled.")),
        "error" => (JobEnd::Failed, Some("The printer stopped on an error.")),
        "klippy_shutdown" => (
            JobEnd::Failed,
            Some("The printer's firmware shut down during the print."),
        ),
        "klippy_disconnect" => (
            JobEnd::Failed,
            Some("The printer's firmware stopped answering during the print."),
        ),
        "interrupted" | "server_exit" => (
            JobEnd::Failed,
            Some("The printer lost power or restarted during the print."),
        ),
        _ => (JobEnd::Unfinished, None),
    };
    let meta = job.get("metadata").unwrap_or(&Value::Null);
    let fed = job.get("filament_used").and_then(num);
    let whole = meta.get("filament_total").and_then(num);
    let uses = JobFacts::from_moonraker(meta)
        .map(|facts| uses(&facts, end, fed, whole))
        .unwrap_or_default();
    Some(PastJob {
        key: format!("moonraker:{id}:{started}"),
        name: base_name(&file)?,
        end,
        cause: cause.map(str::to_string),
        started,
        ended: job.get("end_time").and_then(seconds),
        print_secs: job.get("print_duration").and_then(seconds),
        uses,
        file_kept: job.get("exists").and_then(Value::as_bool) == Some(true),
        bytes: meta.get("size").and_then(Value::as_u64),
        file,
    })
}

fn moonraker_totals(result: &Value) -> Option<Totals> {
    let all = result.get("job_totals")?;
    Some(Totals {
        jobs: seconds(all.get("total_jobs")?)?,
        print_secs: all.get("total_print_time").and_then(seconds)?,
        filament_mm: all.get("total_filament_used").and_then(num)?,
    })
}

fn from_stock(job: &Value, files: &[Value], root: Option<&str>) -> Option<PastJob> {
    let path = job.get("filename")?.as_str()?.trim();
    let started = seconds(job.get("starttime")?).filter(|s| *s > 0)?;
    let id = job.get("id").and_then(seconds).unwrap_or(started);
    let print_secs = job.get("usagetime").and_then(seconds);
    let finished = job.get("printfinish").and_then(num) == Some(1.0);
    let end = if finished {
        JobEnd::Finished
    } else {
        JobEnd::Unfinished
    };
    let bytes = job.get("size").and_then(seconds).filter(|b| *b > 0);
    // The listing describes the file there now, which may be a newer one of
    // the same name.
    let entry = files.iter().find(|e| {
        let size = e.get("file_size").and_then(seconds);
        e.get("path").and_then(Value::as_str) == Some(path)
            && (size.is_none() || bytes.is_none() || size == bytes)
    });
    let fed = job.get("usagematerial").and_then(num);
    let uses = entry
        .and_then(JobFacts::from_listing)
        // The list gives no whole length, so a part print goes by length.
        .map(|facts| uses(&facts, end, fed, None))
        .unwrap_or_default();
    let relative = root
        .and_then(|r| path.strip_prefix(r))
        .map(|p| p.trim_start_matches('/'));
    Some(PastJob {
        key: format!("creality:{id}:{started}"),
        file: relative.unwrap_or(path).to_string(),
        name: base_name(path)?,
        end,
        cause: None,
        started,
        ended: print_secs.map(|s| started + s),
        print_secs,
        uses,
        file_kept: entry.is_some() && relative.is_some(),
        bytes,
    })
}

fn stock_totals(state: &Value) -> Option<Totals> {
    Some(Totals {
        jobs: state.get("totalJob").and_then(seconds)?,
        print_secs: state.get("totalUsageTime").and_then(seconds)?,
        filament_mm: state.get("totalUsageMaterial").and_then(num)?,
    })
}

/// What each filament gave, from the slicer's weights and the length fed.
fn uses(facts: &JobFacts, end: JobEnd, fed: Option<f64>, whole: Option<f64>) -> Vec<ToolUse> {
    let share = match (fed, whole) {
        (Some(fed), Some(whole)) if whole > 0.0 => Some((fed / whole).clamp(0.0, 1.0)),
        _ => None,
    };
    let alone = facts.tools.len() == 1;
    facts
        .tools
        .iter()
        .map(|t| {
            let slicer = t.grams.filter(|g| *g >= 0.0);
            let by_length = || {
                let mm = fed.filter(|mm| alone && *mm >= 0.0)?;
                let density = density(t.material.as_deref()?)?;
                Some((mm * STRAND / 1000.0 * density) as f32)
            };
            let (grams, from) = match (slicer, end, share) {
                (Some(g), JobEnd::Finished, _) => (Some(g), GramsFrom::Slicer),
                (Some(g), _, Some(share)) => {
                    (Some((f64::from(g) * share) as f32), GramsFrom::Share)
                }
                (slicer, ..) => {
                    let grams = by_length();
                    // Never more than the whole job takes.
                    let grams = match (grams, slicer) {
                        (Some(g), Some(most)) => Some(g.min(most)),
                        (g, _) => g,
                    };
                    (grams, GramsFrom::Length)
                }
            };
            ToolUse {
                tool: t.tool,
                material: t.material.clone(),
                color: t.color.clone(),
                grams,
                from,
            }
        })
        .collect()
}

/// Grams per cubic centimeter, or `None` for a material not known here.
fn density(material: &str) -> Option<f64> {
    let m = material.trim().to_ascii_uppercase();
    // Filled and foamed blends differ too much from the plain material.
    let base = m.split(['-', '+', ' ']).next().unwrap_or("");
    Some(match base {
        "PLA" => 1.24,
        "PETG" | "PET" | "PCTG" => 1.27,
        "ABS" => 1.04,
        "ASA" => 1.07,
        "TPU" => 1.21,
        "PC" => 1.20,
        "PA" | "NYLON" => 1.14,
        _ => return None,
    })
}

/// A count from 0. More than any real time or size means a broken answer.
fn seconds(v: &Value) -> Option<u64> {
    num(v).filter(|n| (0.0..1e11).contains(n)).map(|n| n as u64)
}

/// Copy the exact sliced file a finished job ran from the printer into `out`.
/// Returns its size.
pub fn copy_job_file(target: &Target, job: &PastJob, out: &mut dyn Write) -> Result<u64, String> {
    let Link::Lan { ip, ports } = &target.link else {
        return Err("A printer on USB can't send its files.".into());
    };
    if !crate::print_alerts::is_lan_ip(ip) {
        return Err("Only printers on this network can be used.".into());
    }
    if job.end != JobEnd::Finished {
        return Err("Only a print that finished can be cloned.".into());
    }
    if !job.file_kept {
        return Err(
            "The printer no longer has that exact file, or doesn't let Nyx copy it.".into(),
        );
    }
    let path: Vec<String> = job.file.split('/').map(http::encode).collect();
    if job.file.split('/').any(|p| matches!(p, "" | "." | "..")) {
        return Err("The printer gave that file a path Nyx won't follow.".into());
    }
    let copied = http::copy(
        *ip,
        ports.moonraker,
        &format!("/server/files/gcodes/{}", path.join("/")),
        target.key.as_deref(),
        MAX_FILE,
        out,
    )?;
    if copied == 0 || job.bytes.is_some_and(|b| b != copied) {
        return Err(
            "The file on the printer isn't the one that job ran, so it wasn't kept.".into(),
        );
    }
    Ok(copied)
}
