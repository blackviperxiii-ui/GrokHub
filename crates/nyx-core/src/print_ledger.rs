//! Spools, resin bottles and print jobs, in `print-lab-filament.json` in the
//! config folder. The app and its chat tools share this one writer.
//!
//! [`sync`] reads a printer's jobs and takes what each ended job used off the
//! spool it came from, once per job however often it runs. It picks a spool
//! only when there is one that fits; otherwise the job waits for a person to
//! say. What the printer reads from an RFID tag is kept beside the ledger's
//! own weight and never replaces it.

use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::creality::{self, JobEnd, PastJob, PrinterLog, Slot, SlotState, Target, Totals};
use crate::work_file::{lock_board, write_private_atomic};

mod memory;
pub use memory::{set_pin, Calibration, PaSource, Pin, SizeUnit};
mod ratings;
pub use ratings::{
    change_direction, forget_learned_ratings, link_ai_review_to_job, rate,
    record_ai_review_decisions, record_vision_outcome, remove_review_pins, remove_setting_pin,
    save_setting_pin, AiReviewDecision, ConfidenceLevel, Outcome, PastPrints, Rated, RatedFilament,
    Rating, RatingSource, SettingPin, SettingPreferenceSummary, VisionIngest, Wanted,
    MAX_AI_REVIEWS_PER_PAIR, PREFERENCE_HALF_LIFE_DECISIONS, RESOLVED_GREAT_STREAK,
    SUPPRESS_SKIP_THRESHOLD,
};

pub const LEDGER_FILE: &str = "print-lab-filament.json";
/// Jobs kept per printer. Each read of a printer asks for fewer than this.
const JOBS_KEPT: usize = 200;
/// How far apart two lists of one printer may start the same print, in
/// seconds: one can count heating and the other not.
const SAME_START: u64 = 15 * 60;
/// RFID and ledger apart by more than this share of a full spool is worth a
/// look. The tag reads in whole percents and the printer rounds.
const DRIFT: f32 = 0.05;
const MAX_GRAMS: f32 = 20_000.0;

/// A box and slot on the printer, by the printer's own numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotAt {
    pub box_id: i64,
    pub slot_id: i64,
}

/// What a printer last said about a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotReading {
    /// Empty when the slot is.
    pub material: String,
    pub color: Option<String>,
    /// How much an RFID tag says is left. `None` for a spool without one:
    /// the printer only guesses then.
    pub rfid_percent: Option<f32>,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Spool {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub material: String,
    /// `#rrggbb`, or empty.
    pub color: String,
    /// Filament left.
    pub grams: f32,
    /// Filament on the spool when it was full.
    pub capacity: Option<f32>,
    /// The saved printer it is on, or empty.
    pub printer: String,
    pub slot: Option<SlotAt>,
    pub reading: Option<SlotReading>,
    /// When a person last gave `grams`. Only jobs that ended later count.
    pub since: u64,
    /// When it last became this material and color on this printer. Prints that
    /// ended there before came off something else.
    pub placed: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calibrations: Vec<Calibration>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Resin {
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// Like `Standard` or `Water washable`.
    pub kind: String,
    pub color: String,
    /// Resin left, in milliliters.
    pub ml: f32,
    pub capacity: Option<f32>,
    pub printer: String,
}

/// What a job took off a spool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Taken {
    pub spool: String,
    /// What really came off: less than the job used when the ledger had less.
    pub grams: f32,
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Use {
    #[serde(flatten)]
    pub need: creality::ToolUse,
    #[serde(default)]
    pub taken: Option<Taken>,
    /// A person chose the spool, or that none counts, so [`sync`] leaves it.
    #[serde(default)]
    pub by_hand: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub printer: String,
    #[serde(flatten)]
    pub job: PastJob,
    /// [`PastJob::uses`], with the spool each came from.
    pub spent: Vec<Use>,
    /// When this computer last saw it running, and first saw it over. These
    /// place its end by the clock spools are weighed by.
    #[serde(default)]
    pub ran_ms: Option<u64>,
    #[serde(default)]
    pub over_ms: Option<u64>,
    /// How it turned out, once the person said.
    #[serde(default)]
    pub rating: Option<Rating>,
}

impl Job {
    /// Whether it ended before `at_ms`. `None` when nothing says. The
    /// printer's clock can be wrong, so it is asked last.
    fn ended_before(&self, at_ms: u64) -> Option<bool> {
        if self.over_ms.is_some_and(|over| over < at_ms) {
            return Some(true);
        }
        if self.ran_ms.is_some_and(|ran| ran >= at_ms) {
            return Some(false);
        }
        Some(self.job.ended?.saturating_mul(1000) < at_ms)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ledger {
    pub spools: Vec<Spool>,
    pub resins: Vec<Resin>,
    pub jobs: Vec<Job>,
    /// Ratings of jobs that are no longer listed.
    pub rated: Vec<Rated>,
    /// Per-printer + filament AI pre-slice review decisions (accept / skip).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_reviews: Vec<AiReviewDecision>,
    /// Per-printer + model AI-review setting pins preserved across tunes and re-slices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setting_pins: Vec<SettingPin>,
    /// Per-model + printer calibration-memory pins (spool / process memory).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<Pin>,
}

/// The saved ledger. A missing file is an empty one; a damaged file is an
/// error, so it is never written over.
pub fn load(config_dir: &Path) -> Result<Ledger, String> {
    match std::fs::read_to_string(config_dir.join(LEDGER_FILE)) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| "The filament ledger can't be read.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
        Err(e) => Err(format!("The filament ledger can't be read: {e}")),
    }
}

/// Change the ledger on disk. Nothing is written when `change` fails.
fn edit<R>(
    config_dir: &Path,
    change: impl FnOnce(&mut Ledger) -> Result<R, String>,
) -> Result<R, String> {
    static HERE: Mutex<()> = Mutex::new(());
    let _here = HERE.lock().unwrap_or_else(|e| e.into_inner());
    let path = config_dir.join(LEDGER_FILE);
    let _lock = lock_board(&path)
        .map_err(|_| "The filament ledger is in use. Try again in a moment.".to_string())?;
    let before = load(config_dir)?;
    let mut ledger = before.clone();
    let out = change(&mut ledger)?;
    if ledger != before {
        let text = serde_json::to_vec_pretty(&ledger).map_err(|e| e.to_string())?;
        write_private_atomic(&path, &text)?;
    }
    Ok(out)
}

fn new_id(kind: &str) -> Result<String, String> {
    let mut raw = [0u8; 8];
    getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
    Ok(format!("{kind}-{}", hex::encode(raw)))
}

// --- Spools and bottles ---

/// A new spool, or what to change on a saved one. A field left out keeps its
/// value, so a stale screen can't undo what a print just took.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SpoolEdit {
    pub id: Option<String>,
    pub name: Option<String>,
    pub vendor: Option<String>,
    pub material: Option<String>,
    pub color: Option<String>,
    pub grams: Option<f32>,
    /// 0 forgets it.
    pub capacity: Option<f32>,
    pub printer: Option<String>,
    #[serde(deserialize_with = "given")]
    pub slot: Option<Option<SlotAt>>,
}

/// Tells `null` (clear it) from a field left out (keep it).
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<SlotAt>>, D::Error> {
    Option::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ResinEdit {
    pub id: Option<String>,
    pub name: Option<String>,
    pub vendor: Option<String>,
    pub kind: Option<String>,
    pub color: Option<String>,
    pub ml: Option<f32>,
    /// 0 forgets it.
    pub capacity: Option<f32>,
    pub printer: Option<String>,
}

fn put_text(into: &mut String, given: Option<String>, what: &str) -> Result<(), String> {
    let Some(text) = given else { return Ok(()) };
    let text = text.trim();
    if text.chars().count() > 64 || text.chars().any(char::is_control) {
        return Err(format!("Keep the {what} to 64 plain characters."));
    }
    *into = text.to_string();
    Ok(())
}

fn put_color(into: &mut String, given: Option<String>) -> Result<(), String> {
    let Some(raw) = given else { return Ok(()) };
    let raw = raw.trim().to_ascii_lowercase();
    let plain = raw
        .strip_prefix('#')
        .is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if !raw.is_empty() && !plain {
        return Err("Give the color as #RRGGBB, or leave it out.".into());
    }
    *into = raw;
    Ok(())
}

fn amount(value: f32, what: &str) -> Result<f32, String> {
    if (0.0..=MAX_GRAMS).contains(&value) {
        Ok(value)
    } else {
        Err(format!("Give the {what} as a number from 0 to 20000."))
    }
}

fn put_capacity(into: &mut Option<f32>, given: Option<f32>) -> Result<(), String> {
    if let Some(full) = given {
        *into = Some(amount(full, "full amount")?).filter(|f| *f > 0.0);
    }
    Ok(())
}

/// Add a spool, or change the one `change.id` names.
pub fn save_spool(config_dir: &Path, change: SpoolEdit, now_ms: u64) -> Result<Spool, String> {
    save_spool_with_measurements(config_dir, change, Vec::new(), now_ms)
}

/// Only the measurement editor may supply measurements. In particular,
/// deserializing a chat tool's SpoolEdit cannot mark a guess as measured.
pub fn save_spool_with_measurements(
    config_dir: &Path,
    change: SpoolEdit,
    measurements: Vec<Calibration>,
    now_ms: u64,
) -> Result<Spool, String> {
    edit(config_dir, |ledger| {
        let mut spool = match change.id.as_deref() {
            Some(id) => ledger
                .spools
                .iter()
                .find(|s| s.id == id)
                .cloned()
                .ok_or("That spool isn't in the ledger any more.")?,
            None => {
                if change.grams.is_none() {
                    return Err("Say how many grams are left on the spool.".into());
                }
                Spool {
                    id: new_id("spool")?,
                    ..Spool::default()
                }
            }
        };
        let was = spool.clone();
        put_text(&mut spool.name, change.name, "name")?;
        put_text(&mut spool.vendor, change.vendor, "maker")?;
        put_text(&mut spool.material, change.material, "material")?;
        put_text(&mut spool.printer, change.printer, "printer name")?;
        put_color(&mut spool.color, change.color)?;
        put_capacity(&mut spool.capacity, change.capacity)?;
        if spool.material.is_empty() {
            return Err("Say what the spool is, like PLA or PETG.".into());
        }
        for measured in measurements {
            spool.record(measured, now_ms)?;
        }
        if let Some(grams) = change.grams {
            spool.grams = amount(grams, "grams left")?;
            spool.since = now_ms;
        }
        if let Some(slot) = change.slot {
            spool.slot = slot;
        }
        if spool.printer.is_empty() {
            spool.slot = None;
        }
        if (&spool.printer, spool.slot) != (&was.printer, was.slot) {
            spool.reading = None;
        }
        if !same(&spool.printer, &was.printer)
            || !same(&spool.material, &was.material)
            || spool.color != was.color
        {
            spool.placed = now_ms;
        }
        if let Some(at) = spool.slot {
            // One slot holds one spool, so the last one put there stays.
            for other in ledger.spools.iter_mut().filter(|o| {
                o.id != spool.id && o.slot == Some(at) && same(&o.printer, &spool.printer)
            }) {
                other.slot = None;
                other.reading = None;
            }
        }
        match ledger.spools.iter_mut().find(|s| s.id == spool.id) {
            Some(saved) => *saved = spool.clone(),
            None => ledger.spools.push(spool.clone()),
        }
        Ok(spool)
    })
}

/// Take a spool out of the ledger. Jobs keep what they used.
pub fn remove_spool(config_dir: &Path, id: &str) -> Result<(), String> {
    edit(config_dir, |ledger| {
        let before = ledger.spools.len();
        ledger.spools.retain(|s| s.id != id);
        if ledger.spools.len() == before {
            return Err("That spool isn't in the ledger any more.".into());
        }
        Ok(())
    })
}

/// Add a resin bottle, or change the one `change.id` names.
pub fn save_resin(config_dir: &Path, change: ResinEdit) -> Result<Resin, String> {
    edit(config_dir, |ledger| {
        let mut resin = match change.id.as_deref() {
            Some(id) => ledger
                .resins
                .iter()
                .find(|r| r.id == id)
                .cloned()
                .ok_or("That resin isn't in the ledger any more.")?,
            None => {
                if change.ml.is_none() {
                    return Err("Say how many milliliters are left.".into());
                }
                Resin {
                    id: new_id("resin")?,
                    ..Resin::default()
                }
            }
        };
        put_text(&mut resin.name, change.name, "name")?;
        put_text(&mut resin.vendor, change.vendor, "maker")?;
        put_text(&mut resin.kind, change.kind, "type")?;
        put_text(&mut resin.printer, change.printer, "printer name")?;
        put_color(&mut resin.color, change.color)?;
        put_capacity(&mut resin.capacity, change.capacity)?;
        if let Some(ml) = change.ml {
            resin.ml = amount(ml, "milliliters left")?;
        }
        if resin.name.is_empty() && resin.kind.is_empty() {
            return Err("Give the resin a name or a type.".into());
        }
        match ledger.resins.iter_mut().find(|r| r.id == resin.id) {
            Some(saved) => *saved = resin.clone(),
            None => ledger.resins.push(resin.clone()),
        }
        Ok(resin)
    })
}

pub fn remove_resin(config_dir: &Path, id: &str) -> Result<(), String> {
    edit(config_dir, |ledger| {
        let before = ledger.resins.len();
        ledger.resins.retain(|r| r.id != id);
        if ledger.resins.len() == before {
            return Err("That resin isn't in the ledger any more.".into());
        }
        Ok(())
    })
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

// --- What prints used ---

impl Ledger {
    /// Put back what a use took, unless the spool was weighed again since.
    /// False when it was, and nothing can be undone.
    fn give_back(&mut self, job: usize, nth: usize) -> bool {
        let Some(taken) = self.jobs[job].spent[nth].taken.clone() else {
            return true;
        };
        match self.spools.iter_mut().find(|s| s.id == taken.spool) {
            Some(spool) if spool.since > taken.at_ms => return false,
            Some(spool) => spool.grams += taken.grams,
            None => {}
        }
        self.jobs[job].spent[nth].taken = None;
        true
    }

    /// Take a use's grams off a spool. Nothing comes off one weighed after the
    /// job ended, because that weight has it already.
    fn take(&mut self, job: usize, nth: usize, spool: &str, now_ms: u64) {
        let Some(since) = self.spools.iter().find(|s| s.id == spool).map(|s| s.since) else {
            return;
        };
        let weighed_after = self.jobs[job].ended_before(since) == Some(true);
        let used = &mut self.jobs[job].spent[nth];
        let (Some(grams), Some(spool)) = (
            used.need.grams,
            self.spools.iter_mut().find(|s| s.id == spool),
        ) else {
            return;
        };
        let off = if weighed_after {
            0.0
        } else {
            grams.min(spool.grams).max(0.0)
        };
        spool.grams -= off;
        used.taken = Some(Taken {
            spool: spool.id.clone(),
            grams: off,
            at_ms: now_ms.max(spool.since),
        });
    }

    /// The one spool a use can only have come from. `one_feed` is whether the
    /// printer has a single place to feed from, so its one spool is the one,
    /// whatever color the slicer was told.
    fn only_match(&self, job: usize, nth: usize, one_feed: bool) -> Option<String> {
        let j = &self.jobs[job];
        let need = &j.spent[nth].need;
        let material = need.material.as_deref()?;
        let on: Vec<&Spool> = self
            .spools
            .iter()
            .filter(|s| same(&s.printer, &j.printer))
            .collect();
        let fits: Vec<&&Spool> = on.iter().filter(|s| same(&s.material, material)).collect();
        let color: Vec<&&&Spool> = fits
            .iter()
            .filter(|s| need.color.as_deref().is_some_and(|c| same(c, &s.color)))
            .collect();
        let found = match (&color[..], &fits[..]) {
            ([one], _) => one.id.clone(),
            ([], [one])
                if one_feed && (need.color.is_none() || (on.len() == 1 && one.slot.is_none())) =>
            {
                one.id.clone()
            }
            _ => return None,
        };
        // A spool weighed after the job ended already shows what it used, and
        // one put there after wasn't what it used.
        let spool = self.spools.iter().find(|s| s.id == found)?;
        let before = j.ended_before(spool.since.max(spool.placed))?;
        (!before).then_some(found)
    }

    /// Take in a printer's jobs and slots. Running it again changes nothing.
    fn count(&mut self, printer: &str, log: &PrinterLog, now_ms: u64) {
        // A ledger written by hand has no date; it holds from now on.
        for spool in self.spools.iter_mut().filter(|s| s.since == 0) {
            spool.since = now_ms;
        }
        self.read_slots(printer, log, now_ms);
        // A job older than a full ledger keeps was let go. Counting it again
        // would take its filament again on every read.
        let kept = self.jobs.iter().filter(|j| same(&j.printer, printer));
        let oldest = (kept.clone().count() >= JOBS_KEPT)
            .then(|| kept.map(|j| j.job.started).min())
            .flatten();
        // Oldest first, so a spool that runs out does so in the right job.
        for seen in log.jobs.iter().rev() {
            if self.find_job(printer, seen).is_none() && oldest.is_some_and(|o| seen.started < o) {
                continue;
            }
            let at = self.put_job(printer, seen);
            if self.jobs[at].job.end == JobEnd::Running {
                self.jobs[at].ran_ms = Some(now_ms);
                self.jobs[at].over_ms = None;
                continue;
            }
            self.jobs[at].over_ms.get_or_insert(now_ms);
            for nth in 0..self.jobs[at].spent.len() {
                let used = &self.jobs[at].spent[nth];
                if !used.by_hand && used.taken.is_none() {
                    if let Some(spool) = self.only_match(at, nth, log.one_feed) {
                        self.take(at, nth, &spool, now_ms);
                    }
                }
            }
        }
        self.prune(printer);
    }

    fn find_job(&self, printer: &str, seen: &PastJob) -> Option<usize> {
        let source = |key: &str| key.split(':').next().map(str::to_string);
        self.jobs.iter().position(|j| {
            same(&j.printer, printer)
                && (j.job.key == seen.key
                    // The printer's other list of the same print.
                    || (source(&j.job.key) != source(&seen.key)
                        && j.job.name == seen.name
                        && j.job.started.abs_diff(seen.started) <= SAME_START))
        })
    }

    /// Add a job, or bring the saved one up to date. Returns where it is.
    fn put_job(&mut self, printer: &str, seen: &PastJob) -> usize {
        let running = seen.end == JobEnd::Running;
        let spent = |uses: &[creality::ToolUse]| -> Vec<Use> {
            uses.iter()
                .map(|need| Use {
                    need: creality::ToolUse {
                        // What a running print fed so far isn't its weight.
                        grams: need.grams.filter(|_| !running),
                        ..need.clone()
                    },
                    taken: None,
                    by_hand: false,
                })
                .collect()
        };
        let Some(at) = self.find_job(printer, seen) else {
            self.jobs.push(Job {
                printer: printer.to_string(),
                spent: spent(&seen.uses),
                job: PastJob {
                    uses: Vec::new(),
                    ..seen.clone()
                },
                ran_ms: None,
                over_ms: None,
                rating: None,
            });
            return self.jobs.len() - 1;
        };
        let ended_differently = self.jobs[at].job.end != seen.end;
        let unweighed = self.jobs[at].spent.iter().all(|u| u.need.grams.is_none());
        // A print cut short may be listed before its last grams are.
        let settled = seen.end == JobEnd::Finished && !ended_differently && !unweighed;
        if !settled && !running && !seen.uses.is_empty() {
            self.reweigh(at, spent(&seen.uses));
        }
        let saved = &mut self.jobs[at].job;
        // The fault is on the printer's screen only until its next print.
        let cause = match (&seen.cause, &saved.cause) {
            (Some(new), Some(old)) if !ended_differently && old.len() > new.len() => {
                Some(old.clone())
            }
            (None, old) if !ended_differently => old.clone(),
            (new, _) => new.clone(),
        };
        *saved = PastJob {
            uses: Vec::new(),
            cause,
            ..seen.clone()
        };
        at
    }

    /// Replace a job's weights, keeping the spools they came off.
    fn reweigh(&mut self, at: usize, fresh: Vec<Use>) {
        let old = self.jobs[at].spent.clone();
        // A list that dropped a filament already counted knows less.
        if old
            .iter()
            .any(|o| o.taken.is_some() && !fresh.iter().any(|f| f.need.tool == o.need.tool))
        {
            return;
        }
        let mut next = Vec::with_capacity(fresh.len());
        for mut new in fresh {
            let was = old.iter().position(|o| o.need.tool == new.need.tool);
            if let Some(nth) = was {
                let taken = old[nth].taken.clone();
                new.by_hand = old[nth].by_hand;
                let changed = old[nth].need.grams != new.need.grams;
                // What came off a spool weighed since stays as it was.
                if !changed || !self.give_back(at, nth) {
                    new.need = old[nth].need.clone();
                    new.taken = taken;
                    next.push((new, None));
                    continue;
                }
                next.push((new, taken));
                continue;
            }
            next.push((new, None));
        }
        let again: Vec<Option<Taken>> = next.iter().map(|(_, t)| t.clone()).collect();
        self.jobs[at].spent = next.into_iter().map(|(u, _)| u).collect();
        for (nth, taken) in again.into_iter().enumerate() {
            if let Some(t) = taken {
                self.take(at, nth, &t.spool, t.at_ms);
            }
        }
    }

    fn read_slots(&mut self, printer: &str, log: &PrinterLog, now_ms: u64) {
        let Some(cfs) = &log.cfs else { return };
        for spool in self.spools.iter_mut().filter(|s| same(&s.printer, printer)) {
            let Some(at) = spool.slot else { continue };
            let slot = cfs
                .boxes
                .iter()
                .flat_map(|b| &b.slots)
                .find(|s| s.at.box_id == at.box_id && s.at.slot_id == at.slot_id);
            if let Some(slot) = slot {
                spool.reading = Some(reading(slot, now_ms));
            }
        }
    }

    fn prune(&mut self, printer: &str) {
        let mut starts: Vec<u64> = self
            .jobs
            .iter()
            .filter(|j| same(&j.printer, printer))
            .map(|j| j.job.started)
            .collect();
        if starts.len() <= JOBS_KEPT {
            return;
        }
        starts.sort_unstable_by(|a, b| b.cmp(a));
        let oldest = starts[JOBS_KEPT - 1];
        let (kept, gone) = std::mem::take(&mut self.jobs)
            .into_iter()
            .partition(|j| !same(&j.printer, printer) || j.job.started >= oldest);
        self.jobs = kept;
        self.keep_ratings(&gone);
    }
}

fn reading(slot: &Slot, now_ms: u64) -> SlotReading {
    SlotReading {
        material: slot.material.clone(),
        color: slot.color.clone(),
        rfid_percent: slot.percent.filter(|_| slot.state == SlotState::Rfid),
        at_ms: now_ms,
    }
}

/// Say which spool a job's filament came from, or with `None` that it counts
/// against no spool. Returns the grams taken off the spool: none when it was
/// weighed after the print, because that weight has it already.
pub fn assign(
    config_dir: &Path,
    printer: &str,
    job: &str,
    tool: u8,
    spool: Option<&str>,
    now_ms: u64,
) -> Result<f32, String> {
    edit(config_dir, |ledger| {
        let at = ledger
            .jobs
            .iter()
            .position(|j| same(&j.printer, printer) && j.job.key == job)
            .ok_or("That print isn't in the history any more.")?;
        let nth = ledger.jobs[at]
            .spent
            .iter()
            .position(|u| u.need.tool == tool)
            .ok_or("That print didn't use that filament.")?;
        if ledger.jobs[at].job.end == JobEnd::Running {
            return Err("That print is still running. Count it once it ends.".into());
        }
        if let Some(id) = spool {
            if !ledger.spools.iter().any(|s| s.id == id) {
                return Err("That spool isn't in the ledger any more.".into());
            }
            if ledger.jobs[at].spent[nth].need.grams.is_none() {
                return Err("The printer didn't say how much that print used. Change the spool's grams instead.".into());
            }
        }
        let now_on = ledger.jobs[at].spent[nth].taken.as_ref();
        if let Some(on) = now_on.filter(|t| Some(t.spool.as_str()) == spool) {
            let grams = on.grams;
            ledger.jobs[at].spent[nth].by_hand = true;
            return Ok(grams);
        }
        if !ledger.give_back(at, nth) {
            return Err("The spool this print came off was weighed again since, so its grams already count it. Change the spools' grams instead.".into());
        }
        ledger.jobs[at].spent[nth].by_hand = true;
        if let Some(id) = spool {
            ledger.take(at, nth, id, now_ms);
        }
        let taken = ledger.jobs[at].spent[nth].taken.as_ref();
        Ok(taken.map_or(0.0, |t| t.grams))
    })
}

// --- Reading a printer into the ledger ---

/// A loaded slot that no spool in the ledger is in.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Untracked {
    pub slot: SlotAt,
    pub material: String,
    pub name: String,
    pub vendor: String,
    pub color: Option<String>,
    /// `None` when the spool has no RFID tag, so a person has to weigh it.
    pub rfid_percent: Option<f32>,
}

/// What a read of one printer found.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Synced {
    pub totals: Option<Totals>,
    pub untracked: Vec<Untracked>,
}

/// Read a printer's jobs and slots, and count what is new.
pub fn sync(
    config_dir: &Path,
    printer: &str,
    target: &Target,
    now_ms: u64,
) -> Result<(Ledger, Synced), String> {
    let log = creality::printer_log(target)?;
    let ledger = edit(config_dir, |ledger| {
        ledger.count(printer, &log, now_ms);
        Ok(ledger.clone())
    })?;
    let synced = found(&ledger, printer, &log, now_ms);
    Ok((ledger, synced))
}

/// What [`sync`] would leave, with nothing saved.
pub fn peek(
    config_dir: &Path,
    printer: &str,
    target: &Target,
    now_ms: u64,
) -> Result<(Ledger, Synced), String> {
    let log = creality::printer_log(target)?;
    let mut ledger = load(config_dir)?;
    ledger.count(printer, &log, now_ms);
    let synced = found(&ledger, printer, &log, now_ms);
    Ok((ledger, synced))
}

fn found(ledger: &Ledger, printer: &str, log: &PrinterLog, now_ms: u64) -> Synced {
    let slots = log.cfs.iter().flat_map(|c| &c.boxes).flat_map(|b| &b.slots);
    let untracked = slots
        .filter(|s| s.state != SlotState::Empty)
        .map(|s| Untracked {
            slot: SlotAt {
                box_id: s.at.box_id,
                slot_id: s.at.slot_id,
            },
            material: s.material.clone(),
            name: s.name.clone(),
            vendor: s.vendor.clone(),
            color: s.color.clone(),
            rfid_percent: reading(s, now_ms).rfid_percent,
        })
        .filter(|u| {
            !ledger
                .spools
                .iter()
                .any(|s| s.slot == Some(u.slot) && same(&s.printer, printer))
        })
        .collect();
    Synced {
        totals: log.totals,
        untracked,
    }
}

/// The jobs saved for one printer, newest first.
pub fn jobs_of(ledger: &Ledger, printer: &str) -> Vec<Job> {
    let mut jobs: Vec<Job> = ledger
        .jobs
        .iter()
        .filter(|j| same(&j.printer, printer))
        .cloned()
        .collect();
    jobs.sort_by_key(|j| std::cmp::Reverse(j.job.started));
    jobs
}

/// How a spool's tag compares with the ledger.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Tag {
    /// Nothing on a printer weighs this spool; only counted prints do.
    ByHand,
    /// The slot has something else in it now.
    Moved { material: String },
    /// The tag gives a percent, but the ledger has no full weight for it.
    Percent { percent: f32 },
    /// `off` is set when the two differ by more than the tag's rounding.
    #[serde(rename_all = "camelCase")]
    Grams { percent: f32, grams: f32, off: bool },
}

pub fn tag(spool: &Spool) -> Tag {
    let Some(r) = &spool.reading else {
        return Tag::ByHand;
    };
    let color_fits = match r.color.as_deref() {
        Some(c) => spool.color.is_empty() || same(c, &spool.color),
        None => true,
    };
    if !same(&r.material, &spool.material) || !color_fits {
        return Tag::Moved {
            material: r.material.clone(),
        };
    }
    match (r.rfid_percent, spool.capacity) {
        (None, _) => Tag::ByHand,
        (Some(percent), None) => Tag::Percent { percent },
        (Some(percent), Some(full)) => {
            let grams = full * percent / 100.0;
            Tag::Grams {
                percent,
                grams,
                off: (grams - spool.grams).abs() > full * DRIFT,
            }
        }
    }
}

// --- Copying a good print ---

/// The folder under Print Lab that copies of finished jobs go in.
pub const KNOWN_GOOD_DIR: &str = "known-good";

/// Copy the exact file a finished job ran into `folder`, under a new name.
/// The printer is asked again first, so a file changed since is refused.
pub fn clone_slice(
    target: &Target,
    job: &str,
    folder: &Path,
) -> Result<std::path::PathBuf, String> {
    let log = creality::printer_log(target)?;
    let found = log
        .jobs
        .into_iter()
        .find(|j| j.key == job)
        // The ledger remembers more prints than one read lists.
        .or_else(|| creality::past_job(target, job))
        .ok_or("The printer no longer lists that print.")?;
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("The folder for cloned slices can't be made: {e}"))?;
    let part = Part(folder.join(format!(".{}.part", new_id("slice")?)));
    let saved = |e: std::io::Error| format!("The cloned slice can't be saved: {e}");
    let mut file = std::fs::File::create_new(&part.0).map_err(saved)?;
    creality::copy_job_file(target, &found, &mut file)?;
    file.sync_all().map_err(saved)?;
    drop(file);
    let stem = safe_stem(&found.name);
    for n in 1..1000 {
        let to = folder.join(match n {
            1 => format!("{stem}.gcode"),
            n => format!("{stem} ({n}).gcode"),
        });
        // Take the name first, so the rename can't replace someone's file.
        match std::fs::File::create_new(&to) {
            Ok(_) => {
                return std::fs::rename(&part.0, &to)
                    .map(|()| to.clone())
                    .map_err(|e| {
                        let _ = std::fs::remove_file(&to);
                        saved(e)
                    })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(saved(e)),
        }
    }
    Err("There are too many clones of that slice already.".into())
}

/// The presets a sliced file was made with, as the slicer wrote them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicePresets {
    pub printer: Option<String>,
    pub process: Option<String>,
    pub filaments: Vec<String>,
    pub layer_height: Option<String>,
}

pub fn slice_presets(file: impl std::io::BufRead) -> std::io::Result<SlicePresets> {
    let mut found = SlicePresets::default();
    for line in file.split(b'\n') {
        let line = line?;
        if line.first() != Some(&b';') {
            continue;
        }
        let line = String::from_utf8_lossy(&line[1..]);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let one = || Some(value.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty());
        match key.trim() {
            "printer_settings_id" => found.printer = one(),
            "print_settings_id" => found.process = one(),
            "layer_height" => found.layer_height = one(),
            "filament_settings_id" => {
                found.filaments = value
                    .split(';')
                    .map(|v| v.trim().trim_matches('"').to_string())
                    .filter(|v| !v.is_empty())
                    .collect();
            }
            _ => {}
        }
    }
    Ok(found)
}

/// A download that is removed unless it was renamed into place.
struct Part(std::path::PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A printer's file name, made safe to use as one here.
fn safe_stem(name: &str) -> String {
    let stem = name.strip_suffix(".gcode").unwrap_or(name);
    let clean: String = stem
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() || creality::hides(c) => '_',
            c => c,
        })
        .take(80)
        .collect();
    let clean = clean.trim_matches(['.', ' ']);
    if clean.is_empty() {
        "print".into()
    } else {
        clean.to_string()
    }
}

#[cfg(test)]
#[path = "print_ledger_tests.rs"]
mod tests;
