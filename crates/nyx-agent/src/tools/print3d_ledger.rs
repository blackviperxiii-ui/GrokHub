//! The filament ledger and print history, for the chat. Reading shows what a
//! printer's jobs would leave on each spool and saves nothing. Writing changes
//! the ledger file or copies a finished job's sliced file here; neither sends
//! anything to a printer.

use std::io::BufReader;

use nyx_core::creality::{JobEnd, Link, SlotState, Target};
use nyx_core::print_ledger::{
    self as ledger, Job, Ledger, RatingSource, ResinEdit, Spool, SpoolEdit, Synced, Tag,
};
use serde_json::{json, Value};

use super::{changed, line, one_line, printer, schema, which, Area};
use crate::tools::{fence::fence, str_field, ToolCtx, ToolOutput};

pub const READ: &str = "print3d_ledger_read";
pub const WRITE: &str = "print3d_ledger_write";
pub const HISTORY: &str = "print3d_history";

const JOBS: usize = 20;

pub fn run(ctx: &ToolCtx<'_>, name: &str, args: &Value) -> ToolOutput {
    let done = match name {
        READ => read(args),
        HISTORY => history(args),
        WRITE => {
            if ctx
                .session
                .is_some_and(crate::tools::registry::session_is_readonly)
            {
                Err(crate::gate::readonly_refusal(name))
            } else {
                write(args)
            }
        }
        other => Err(format!("unknown tool `{other}`")),
    };
    if name == WRITE && done.is_ok() {
        changed(name, Area::Ledger);
    }
    match done {
        Ok(text) => ToolOutput::ok(text),
        Err(why) => ToolOutput::err(why),
    }
}

/// The ledger with one printer's newest jobs counted in.
fn look(name: &str, target: &Target) -> Result<(Ledger, Synced), String> {
    if matches!(target.link, Link::Usb { .. }) {
        return Err(format!(
            "{name} is on USB, so it keeps no job history Nyx can read."
        ));
    }
    ledger::peek(
        &crate::perm::app_config_dir(),
        name,
        target,
        nyx_core::now_ms(),
    )
}

fn read(args: &Value) -> Result<String, String> {
    let mut out = Vec::new();
    let mut loaded = Vec::new();
    let mut held = None;
    if !str_field(args, "printer").is_empty() {
        let (name, target) = printer(args)?;
        match look(&name, &target) {
            Ok((now, synced)) => {
                out.push(format!("Counted with {name}'s newest prints and slots."));
                loaded.extend(synced.untracked.iter().map(|u| {
                    let left = match u.rfid_percent {
                        Some(p) => format!("RFID says {p:.0} % left"),
                        None => "no RFID, so ask the person what is left".into(),
                    };
                    format!(
                        "Loaded and not in the ledger: box {} slot {}: {} {} ({left})",
                        u.slot.box_id,
                        u.slot.slot_id + 1,
                        line(&u.material),
                        u.color.as_deref().unwrap_or("no color given"),
                    )
                }));
                held = Some(now);
            }
            Err(why) => out.push(format!(
                "{name} wasn't read, so its newest prints may not be counted: {why}"
            )),
        }
    }
    let now = match held {
        Some(now) => now,
        None => ledger::load(&crate::perm::app_config_dir())?,
    };
    if now.spools.is_empty() && now.resins.is_empty() {
        out.push("No filament or resin is recorded yet.".into());
    }
    // Names and materials can come off a printer's tag.
    if !now.spools.is_empty() {
        let spools: Vec<String> = now
            .spools
            .iter()
            .map(|s| format!("{}{}", spool_line(s), went(&now, s)))
            .collect();
        out.push(fence("network", &spools.join("\n")));
    }
    out.extend(now.resins.iter().map(|r| {
        let what: Vec<String> = [&r.vendor, &r.name, &r.kind, &r.color]
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(|t| line(t))
            .collect();
        format!("Resin {}: {}, {:.0} ml left", r.id, what.join(" "), r.ml)
    }));
    if !loaded.is_empty() {
        out.push(fence("network", &loaded.join("\n")));
    }
    Ok(out.join("\n"))
}

/// How prints off a spool turned out, as the person said.
fn went(now: &Ledger, s: &Spool) -> String {
    let past = now.past_of(s);
    if past.seen.is_empty() {
        return String::new();
    }
    let seen: Vec<String> = past
        .seen
        .iter()
        .map(|(outcome, times)| format!("{} {times}×", outcome.words()))
        .collect();
    format!("; recent prints: {}", seen.join(", "))
}

fn spool_line(s: &Spool) -> String {
    let what: Vec<String> = [&s.vendor, &s.name, &s.material, &s.color]
        .into_iter()
        .filter(|t| !t.is_empty())
        .map(|t| line(t))
        .collect();
    let place = match (&s.printer[..], s.slot) {
        ("", _) => "on the shelf".to_string(),
        (p, None) => format!("on {}", line(p)),
        (p, Some(at)) => format!("on {} box {} slot {}", line(p), at.box_id, at.slot_id + 1),
    };
    let tag = match ledger::tag(s) {
        Tag::ByHand => "no RFID reading".to_string(),
        Tag::Moved { material } if material.is_empty() => "its slot is empty now".into(),
        Tag::Moved { material } => {
            format!("its slot holds another spool now ({})", line(&material))
        }
        Tag::Percent { percent } => format!("RFID {percent:.0} %, full weight not recorded"),
        Tag::Grams {
            percent,
            grams,
            off,
        } => format!(
            "RFID {percent:.0} % is about {grams:.0} g{}",
            if off { ", which doesn't match" } else { "" }
        ),
    };
    format!(
        "Spool {}: {}, {:.0} g left, {place}; {tag}",
        s.id,
        what.join(" "),
        s.grams
    )
}

fn history(args: &Value) -> Result<String, String> {
    let (name, target) = printer(args)?;
    let (now, totals, note) = match look(&name, &target) {
        Ok((now, synced)) => (now, synced.totals, None),
        Err(why) => {
            let saved = ledger::load(&crate::perm::app_config_dir())?;
            if ledger::jobs_of(&saved, &name).is_empty() {
                return Err(why);
            }
            (
                saved,
                None,
                Some(format!("{name} wasn't read ({why}). These are saved.")),
            )
        }
    };
    let jobs = ledger::jobs_of(&now, &name);
    let mut out: Vec<String> = note.into_iter().collect();
    if let Some(t) = totals {
        out.push(format!(
            "{name} counts {} prints, {:.0} hours and {:.0} m of filament in all.",
            t.jobs,
            t.print_secs as f64 / 3600.0,
            t.filament_mm / 1000.0
        ));
    }
    if jobs.is_empty() {
        out.push(format!("{name} lists no prints."));
        return Ok(out.join("\n"));
    }
    let lines: Vec<String> = jobs.iter().take(JOBS).map(|j| job_line(&now, j)).collect();
    if jobs.len() > JOBS {
        out.push(format!("The newest {JOBS} of {} prints:", jobs.len()));
    }
    out.push(fence("network", &lines.join("\n")));
    Ok(out.join("\n"))
}

fn job_line(now: &Ledger, j: &Job) -> String {
    let end = match j.job.end {
        JobEnd::Running => "running",
        JobEnd::Finished => "finished",
        JobEnd::Stopped => "stopped",
        JobEnd::Failed => "failed",
        JobEnd::Unfinished => "didn't finish, and the printer doesn't say why",
    };
    let went = j.rating.map_or(String::new(), |r| {
        let who = match r.source {
            RatingSource::User => "The person said",
            RatingSource::Vision => "Vision Guard saw, and the person hasn't answered",
        };
        format!(". {who}: {}", r.outcome.words())
    });
    let cause = j
        .job
        .cause
        .as_deref()
        .map_or(String::new(), |c| format!(". {}", one_line(c, 300)));
    let mut out = format!(
        "Job {}: {}: {end}{cause}{went}",
        line(&j.job.key),
        line(&j.job.name)
    );
    for u in &j.spent {
        let from = match &u.taken {
            Some(t) => match now.spools.iter().find(|s| s.id == t.spool) {
                Some(s) => format!("off spool {}", s.id),
                None => "off a spool since removed".into(),
            },
            None if u.by_hand => "not counted, as the person chose".into(),
            None => "off no spool yet".into(),
        };
        out.push_str(&format!(
            "\n  Tool {}: {} {}, {} {from}",
            u.need.tool,
            line(u.need.material.as_deref().unwrap_or("unknown material")),
            u.need.color.as_deref().unwrap_or("no color given"),
            u.need
                .grams
                .map_or("weight not known,".into(), |g| format!("{g:.1} g")),
        ));
    }
    if j.job.end == JobEnd::Finished && j.job.file_kept {
        out.push_str("\n  Its exact sliced file can be cloned.");
    }
    out
}

fn write(args: &Value) -> Result<String, String> {
    let config = crate::perm::app_config_dir();
    let now = nyx_core::now_ms();
    let id = || match str_field(args, "id") {
        id if id.is_empty() => Err(format!("Give the id {READ} shows.")),
        id => Ok(id),
    };
    let job = || match str_field(args, "job") {
        job if job.is_empty() => Err(format!("Give the job {HISTORY} shows.")),
        job => Ok(job),
    };
    match str_field(args, "action").as_str() {
        "save_spool" => {
            let mut change: SpoolEdit = fields(args, "spool")?;
            place(&mut change)?;
            let saved = ledger::save_spool(&config, change, now)?;
            Ok(format!("Saved.\n{}", fence("network", &spool_line(&saved))))
        }
        "remove_spool" => {
            ledger::remove_spool(&config, &id()?)?;
            Ok("Removed that spool from the ledger.".into())
        }
        "save_resin" => {
            let change: ResinEdit = fields(args, "resin")?;
            let saved = ledger::save_resin(&config, change)?;
            Ok(format!("Saved resin {}: {:.0} ml left.", saved.id, saved.ml))
        }
        "remove_resin" => {
            ledger::remove_resin(&config, &id()?)?;
            Ok("Removed that resin from the ledger.".into())
        }
        "count_job" => {
            let (name, target) = printer(args)?;
            let job = job()?;
            let tool = args.get("tool").and_then(Value::as_u64).unwrap_or(0);
            let tool = u8::try_from(tool).map_err(|_| "That print has no such tool.")?;
            let spool = id().ok();
            let saved = ledger::load(&config)?;
            let known = ledger::jobs_of(&saved, &name)
                .iter()
                .filter(|j| j.job.key == job && j.job.end != JobEnd::Running)
                .flat_map(|j| &j.spent)
                .any(|u| u.need.tool == tool && u.need.grams.is_some());
            if !known && matches!(target.link, Link::Lan { .. }) {
                ledger::sync(&config, &name, &target, now)?;
            }
            let grams = ledger::assign(&config, &name, &job, tool, spool.as_deref(), now)?;
            Ok(match spool {
                Some(id) if grams > 0.0 => {
                    format!("That print now counts against spool {id}: {grams:.1} g came off.")
                }
                Some(id) => format!(
                    "That print is now on spool {id}, and nothing came off: the spool was weighed after the print, or was empty."
                ),
                None => "That print now counts against no spool.".into(),
            })
        }
        "clone_slice" => {
            let (name, target) = printer(args)?;
            let folder = config.join("print-lab").join(ledger::KNOWN_GOOD_DIR);
            let path = ledger::clone_slice(&target, &job()?, &folder)?;
            let presets = std::fs::File::open(&path)
                .and_then(|f| ledger::slice_presets(BufReader::new(f)))
                .unwrap_or_default();
            let mut out = vec![format!(
                "Copied the exact file from {name} into {}. Nothing was started.",
                folder.display()
            )];
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let mut made_with = vec![format!("File: {}", line(&file))];
            for (what, value) in [
                ("Printer preset", presets.printer),
                ("Process preset", presets.process),
                ("Layer height", presets.layer_height),
                (
                    "Filament presets",
                    Some(presets.filaments.join(", ")).filter(|f| !f.is_empty()),
                ),
            ] {
                if let Some(value) = value {
                    made_with.push(format!("{what}: {}", one_line(&value, 200)));
                }
            }
            out.push(fence("network", &made_with.join("\n")));
            Ok(out.join("\n"))
        }
        _ => Err("Pick an action: save_spool, remove_spool, save_resin, remove_resin, count_job or clone_slice.".into()),
    }
}

fn fields<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    let given = args
        .get(key)
        .cloned()
        .ok_or_else(|| format!("Give the {key}'s fields in {key}."))?;
    serde_json::from_value(given).map_err(|e| format!("Those {key} fields don't fit: {e}"))
}

/// Use the saved printer's own name, and fill in what a slot's tag says. A
/// slot with no tag gives nothing: its weight has to come from the person.
fn place(change: &mut SpoolEdit) -> Result<(), String> {
    let Some(given) = change.printer.clone().filter(|p| !p.trim().is_empty()) else {
        return Ok(());
    };
    let (name, target) = printer(&json!({"printer": given.trim()}))?;
    change.printer = Some(name);
    let Some(Some(at)) = change.slot else {
        return Ok(());
    };
    if change.id.is_some() || change.grams.is_some() || matches!(target.link, Link::Usb { .. }) {
        return Ok(());
    }
    let cfs = nyx_core::creality::snapshot(&target)?.cfs;
    let slot = cfs
        .iter()
        .flat_map(|c| &c.boxes)
        .flat_map(|b| &b.slots)
        .find(|s| s.at.box_id == at.box_id && s.at.slot_id == at.slot_id)
        .ok_or("The printer has no such slot.")?;
    match (slot.state, slot.percent, change.capacity) {
        (SlotState::Rfid, Some(percent), Some(full)) => {
            change.grams = Some(full * percent / 100.0);
            Ok(())
        }
        (SlotState::Rfid, ..) => {
            Err("Give the spool's full weight in capacity, or the grams left.".into())
        }
        _ => Err("That spool has no RFID tag. Ask the person how many grams are left.".into()),
    }
}

pub fn read_schema() -> Value {
    schema(
        READ,
        "Read the filament and resin ledger: grams or ml left, where each spool is, and how its RFID tag compares. With printer, its newest prints and loaded slots are counted in first. Saves nothing.",
        json!({"printer": {"type": "string", "description": "A saved printer to read too."}}),
        &[],
    )
}

pub fn history_schema() -> Value {
    schema(
        HISTORY,
        "Read a printer's past prints: how each ended and why, grams per filament, which spool they came off, and whether the exact sliced file can be cloned. Reads only.",
        json!({"printer": which()}),
        &[],
    )
}

pub fn write_schema() -> Value {
    let text = |about: &str| json!({"type": "string", "description": about});
    let number = |about: &str| json!({"type": "number", "description": about});
    schema(
        WRITE,
        "Change the filament and resin ledger, or clone a finished print's exact sliced file to this computer. Sends nothing to a printer. Give grams only when the person said them or an RFID tag did.",
        json!({
            "action": {"type": "string", "enum": ["save_spool", "remove_spool", "save_resin", "remove_resin", "count_job", "clone_slice"]},
            "spool": {
                "type": "object",
                "description": "save_spool: what to set. With id, only the fields given change.",
                "properties": {
                    "id": text("A saved spool. Leave out to add one."),
                    "name": text("What the person calls it."),
                    "vendor": text("Who made it."),
                    "material": text("Like PLA or PETG."),
                    "color": text("#RRGGBB"),
                    "grams": number("Filament left. Prints that already ended are taken as counted in."),
                    "capacity": number("Filament when full, in grams."),
                    "printer": text("The saved printer it is on. Empty for the shelf."),
                    "slot": {
                        "type": ["object", "null"],
                        "description": "Its CFS slot, by the printer's numbers. slotId counts from 0.",
                        "properties": {"boxId": {"type": "integer"}, "slotId": {"type": "integer"}},
                        "required": ["boxId", "slotId"],
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            },
            "resin": {
                "type": "object",
                "description": "save_resin: what to set. With id, only the fields given change.",
                "properties": {
                    "id": text("A saved resin. Leave out to add one."),
                    "name": text("What the person calls it."),
                    "vendor": text("Who made it."),
                    "kind": text("Like Standard or Water washable."),
                    "color": text("#RRGGBB"),
                    "ml": number("Milliliters left."),
                    "capacity": number("Milliliters when full."),
                    "printer": text("The printer it is for.")
                },
                "additionalProperties": false
            },
            "id": text("remove_spool, remove_resin: which one. count_job: the spool; leave out to count against none."),
            "printer": which(),
            "job": text("count_job, clone_slice: the job from print3d_history."),
            "tool": {"type": "integer", "description": "count_job: which filament of the job. 0 by default."}
        }),
        &["action"],
    )
}
