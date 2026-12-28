//! The checks before a print, and the receipt a passed set leaves.
//!
//! A receipt is the only way to a [`super::StartPermit`]. It is not `Clone`,
//! and starting takes it by value, so one set of checks starts one print.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use super::cfs::{Cfs, Slot, SlotRef};
use super::control::SlotPlan;
use super::job::{JobFacts, ToolNeed};
use super::router::{Bucket, Fingerprint};
use super::telemetry::Snapshot;
use super::{moonraker, octoprint, stock, Link, Target};

/// How long checks stay good. The plate, the spools and the printer change.
pub const RECEIPT_TTL: Duration = Duration::from_secs(600);
/// Extra filament a print may use for purging and priming.
const PURGE: f32 = 1.1;
const PURGE_PER_CHANGE_G: f32 = 5.0;
/// The longest file name shown whole on a card.
const MAX_NAME: usize = 100;
/// A full spool. The CFS reports what is left as a share of one.
const SPOOL_G: f32 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    /// Nothing here can see it, so the person's tap answers for it.
    Confirm,
    /// The print can't start.
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub what: &'static str,
    pub verdict: Verdict,
    pub detail: String,
}

/// Leveling and camera calibration before the first layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SelfTest {
    On,
    Off,
}

impl SelfTest {
    /// On unless the job prints TPU, whose soft filament the calibration lines
    /// smear, or the person opted out: they said no, or the file uses a
    /// pressure advance they measured.
    pub fn for_job(materials: &[&str], opt_out: bool) -> Self {
        let soft = materials
            .iter()
            .any(|m| m.to_ascii_uppercase().contains("TPU"));
        if soft || opt_out {
            Self::Off
        } else {
            Self::On
        }
    }

    /// `enableSelfTest` on the wire.
    pub(super) fn wire(self) -> u8 {
        match self {
            Self::On => 1,
            Self::Off => 0,
        }
    }
}

/// Where the filament comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Feed {
    /// The CFS slots that match, or the spool holder when there is no CFS.
    #[default]
    Auto,
    SpoolHolder,
    /// Slicer filament number to CFS slot.
    Slots(Vec<(u8, SlotRef)>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreflightAsk {
    /// The sliced file's name on the printer.
    pub file: String,
    /// What the file needs, when the caller read it. Otherwise the printer's
    /// own reading is used.
    pub job: Option<JobFacts>,
    pub feed: Feed,
    pub skip_self_test: bool,
}

#[derive(Debug)]
pub struct Preflight {
    pub checks: Vec<Check>,
    /// There only when no check failed.
    pub receipt: Option<Receipt>,
}

/// How the print will be started.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Plan {
    /// `colorMatch`, then `multiColorPrint`. `slots` is never empty: an
    /// empty match starts a print the printer thinks has no filament.
    Cfs {
        path: String,
        slots: Vec<(u8, Slot)>,
        self_test: SelfTest,
    },
    /// Creality OS from the spool holder.
    Spool {
        path: String,
        self_test: SelfTest,
    },
    Moonraker,
    OctoPrint,
    /// A file on the printer's SD card, over USB.
    Sd,
    /// A Halot resin printer: `START_PRINT` with the file name.
    Halot,
}

/// Proof that the checks passed for one file on one printer.
#[derive(Debug)]
pub struct Receipt {
    pub(super) target: Target,
    pub(super) fingerprint: Fingerprint,
    pub(super) file: String,
    /// The printer's own record of the file, to notice another one put in
    /// its place.
    pub(super) record: String,
    pub(super) plan: Plan,
    pub(super) issued: Instant,
}

impl Receipt {
    pub fn file(&self) -> &str {
        &self.file
    }

    pub fn expired(&self) -> bool {
        self.issued.elapsed() > RECEIPT_TTL
    }

    /// The printer the checks were about.
    pub fn printer(&self) -> (&Target, &Fingerprint) {
        (&self.target, &self.fingerprint)
    }

    /// The CFS slots to watch once the print runs; `None` when it does not
    /// feed from the CFS.
    pub fn slot_plan(&self) -> Option<SlotPlan> {
        let Plan::Cfs { slots, .. } = &self.plan else {
            return None;
        };
        Some(SlotPlan {
            file: self.file.clone(),
            slots: slots.iter().map(|(_, s)| s.clone()).collect(),
        })
    }

    /// Whether the printer levels and calibrates first; `None` where this
    /// can't ask it to.
    pub fn self_test(&self) -> Option<SelfTest> {
        match &self.plan {
            Plan::Cfs { self_test, .. } | Plan::Spool { self_test, .. } => Some(*self_test),
            _ => None,
        }
    }
}

struct Checks(Vec<Check>);

impl Checks {
    fn add(&mut self, what: &'static str, verdict: Verdict, detail: impl Into<String>) {
        self.0.push(Check {
            what,
            verdict,
            detail: detail.into(),
        });
    }
}

/// Check that `ask.file` can print on `target` right now. Writes nothing to
/// the printer.
pub fn preflight(target: &Target, ask: PreflightAsk) -> Result<Preflight, String> {
    let snap = super::snapshot(target)?;
    let file = ask.file.trim();
    // The name goes into a command and onto the card, so it has to read the
    // same in both.
    let odd = |c: char| c.is_control() || "/\\\";".contains(c) || hides(c);
    if file.is_empty() || file.chars().count() > MAX_NAME || file.chars().any(odd) {
        return Err(format!(
            "Name the sliced file as it is on the printer: no folder, quotes or line breaks, and up to {MAX_NAME} characters."
        ));
    }
    if snap.fingerprint.bucket == Bucket::Marlin
        && (!super::control::plain_name(file) || file.contains(' '))
    {
        return Err(
            "Over USB the file name can have only plain letters, digits and . _ - + ( ).".into(),
        );
    }
    let found = find_file(target, &snap.fingerprint, file)?;
    Ok(judge(target, snap, &ask, file, found))
}

/// Characters that show nothing or turn the text around them.
pub fn hides(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{2028}' | '\u{2029}' | '\u{e0000}'..='\u{e007f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A sliced file as the printer has it.
pub(super) struct OnPrinter {
    /// What a Creality start command wants.
    path: String,
    /// What the printer read from it.
    job: Option<JobFacts>,
    /// Changes when another file takes its name.
    pub(super) record: String,
}

/// Look the file up on the printer. `None` when it is not there.
pub(super) fn find_file(
    target: &Target,
    print: &Fingerprint,
    file: &str,
) -> Result<Option<OnPrinter>, String> {
    let named = || OnPrinter {
        path: file.to_string(),
        job: None,
        record: String::new(),
    };
    let record = |entry: &Value, keys: &[&str]| {
        keys.iter()
            .map(|k| format!("{k}={}\n", entry.get(*k).unwrap_or(&Value::Null)))
            .collect::<String>()
    };
    let Link::Lan { ip, ports } = &target.link else {
        // Marlin has no sure way to look a name up; see the "File" check.
        return Ok(Some(named()));
    };
    let key = target.key.as_deref();
    Ok(match print.bucket {
        Bucket::Moonraker => {
            let meta = moonraker::file(*ip, ports.moonraker, key, file);
            let root = moonraker::gcode_root(*ip, ports.moonraker, key);
            meta.zip(root).map(|(meta, root)| OnPrinter {
                path: format!("{root}/{file}"),
                job: JobFacts::from_moonraker(&meta),
                record: record(&meta, &["size", "modified"]),
            })
        }
        Bucket::CrealityOs => {
            let entry = stock::Session::open(*ip, ports.stock)?.file(file);
            entry.and_then(|entry| {
                Some(OnPrinter {
                    path: entry.get("path")?.as_str()?.to_string(),
                    job: JobFacts::from_listing(&entry),
                    record: record(
                        &entry,
                        &[
                            "path",
                            "timeCost",
                            "consumables",
                            "filamentWeight",
                            "material",
                            "file_size",
                            "create_time",
                        ],
                    ),
                })
            })
        }
        Bucket::OctoPrint => {
            let entry = octoprint::file(*ip, ports.octoprint, key, file);
            entry.map(|entry| OnPrinter {
                record: record(&entry, &["size", "date", "hash"]),
                ..named()
            })
        }
        Bucket::Marlin => None,
        // No public source records a file-list command, so a Halot file is
        // taken as named. The person confirms it on the card.
        Bucket::Halot => Some(named()),
    })
}

fn judge(
    target: &Target,
    snap: Snapshot,
    ask: &PreflightAsk,
    file: &str,
    found: Option<OnPrinter>,
) -> Preflight {
    let mut checks = Checks(Vec::new());
    let state = snap.telemetry.state;
    let mut detail = format!("It is {}.", state.label());
    if let Some(why) = &snap.telemetry.message {
        detail = format!("{detail} {why}");
    }
    checks.add(
        "Printer",
        if state.ready() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        detail,
    );
    match &found {
        // Marlin can't be asked. The start stops when the file won't open.
        Some(_) if snap.fingerprint.bucket == Bucket::Marlin => checks.add(
            "File",
            Verdict::Confirm,
            format!("{file} is on the printer's SD card."),
        ),
        Some(_) if snap.fingerprint.bucket == Bucket::Halot => checks.add(
            "File",
            Verdict::Confirm,
            format!("{file} was uploaded. This printer does not list its files."),
        ),
        Some(_) => checks.add("File", Verdict::Pass, format!("{file} is on the printer.")),
        None => checks.add(
            "File",
            Verdict::Fail,
            format!("{file} is not on the printer. Upload it first."),
        ),
    }
    let (seen, place) = match found {
        Some(f) => (f.job, Some((f.path, f.record))),
        None => (None, None),
    };

    let job = match (&ask.job, seen) {
        (Some(ours), Some(theirs))
            if ours.bytes.is_some() && theirs.bytes.is_some() && ours.bytes != theirs.bytes =>
        {
            checks.add(
                "File",
                Verdict::Fail,
                "The file on the printer is not the one that was uploaded. Upload it again.",
            );
            None
        }
        // The printer sums the file up as one filament, which can't say what
        // a job of several needs.
        (Some(ours), Some(theirs))
            if theirs.bytes.is_none() && !ours.like(&theirs) && ours.tools.len() > 1 =>
        {
            checks.add(
                "File",
                Verdict::Fail,
                "The printer reads another filament list from this file than the one uploaded. Upload it again.",
            );
            None
        }
        // The printer read something else from the file, so it is not the one
        // that was uploaded: a slicer can send another under the same name.
        (Some(ours), Some(theirs)) if theirs.bytes.is_none() && !ours.like(&theirs) => Some(theirs),
        (Some(ours), _) => Some(ours.clone()),
        (None, theirs) => theirs,
    };
    let feed = if snap.fingerprint.bucket == Bucket::Halot {
        checks.add(
            "Vat",
            Verdict::Confirm,
            "The vat has resin, the film is intact, and the last print is off the plate.",
        );
        Some(Vec::new())
    } else {
        let feed = feed(&snap, ask, job.as_ref(), &mut checks);
        checks.add(
            "Build plate",
            Verdict::Confirm,
            "The plate is on, clean and empty.",
        );
        feed
    };

    let failed = checks.0.iter().any(|c| c.verdict == Verdict::Fail);
    let receipt = match (failed, place, feed) {
        (false, Some((path, record)), Some(feed)) => {
            let materials: Vec<&str> = job
                .iter()
                .flat_map(|j| j.tools.iter().filter_map(|t| t.material.as_deref()))
                .chain(feed.iter().map(|(_, s)| s.material.as_str()))
                .chain(
                    snap.cfs
                        .as_ref()
                        .and_then(Cfs::spool_holder)
                        .filter(|_| feed.is_empty())
                        .map(|s| s.material.as_str()),
                )
                .collect();
            let manual_pa = job.as_ref().is_some_and(|j| j.manual_pa);
            let self_test = SelfTest::for_job(&materials, ask.skip_self_test || manual_pa);
            let plan = match snap.fingerprint.bucket {
                _ if !feed.is_empty() => Plan::Cfs {
                    path,
                    slots: feed,
                    self_test,
                },
                _ if snap.fingerprint.creality_ws => Plan::Spool { path, self_test },
                Bucket::OctoPrint => Plan::OctoPrint,
                Bucket::Marlin => Plan::Sd,
                Bucket::Halot => Plan::Halot,
                _ => Plan::Moonraker,
            };
            Some(Receipt {
                target: target.clone(),
                fingerprint: snap.fingerprint,
                file: file.to_string(),
                record,
                plan,
                issued: Instant::now(),
            })
        }
        _ => None,
    };
    Preflight {
        checks: checks.0,
        receipt,
    }
}

/// Which slot feeds each filament: empty for the spool holder, `None` when a
/// check failed.
fn feed(
    snap: &Snapshot,
    ask: &PreflightAsk,
    job: Option<&JobFacts>,
    checks: &mut Checks,
) -> Option<Vec<(u8, Slot)>> {
    let cfs = snap.cfs.as_ref().filter(|_| snap.fingerprint.creality_ws);
    let loaded = cfs.is_some_and(|c| c.feed_slots().next().is_some());
    let asked = match &ask.feed {
        Feed::SpoolHolder => None,
        Feed::Auto if !loaded => None,
        Feed::Auto => Some(None),
        Feed::Slots(slots) => Some(Some(slots)),
    };
    let Some(asked) = asked else {
        // A printer that says nothing about a CFS may still have one.
        if snap.cfs.is_none() && (snap.fingerprint.creality_ws || snap.fingerprint.mac.is_some()) {
            checks.add(
                "Filament changer",
                Verdict::Confirm,
                "The printer reported no CFS, so this prints from the spool holder.",
            );
        }
        spool_holder(cfs, job, checks);
        return Some(Vec::new());
    };
    let mut fail = |why: &str| {
        checks.add("Filament", Verdict::Fail, why);
        None
    };
    let Some(cfs) = cfs else {
        return fail("This printer has no CFS to feed from.");
    };
    let Some(job) = job else {
        return fail("What this file needs can't be read. Upload it from this computer first.");
    };
    let mut picked = Vec::new();
    for need in &job.tools {
        let slot = match asked {
            Some(slots) => slots
                .iter()
                .find(|(tool, _)| *tool == need.tool)
                .and_then(|(_, at)| cfs.feed_slots().find(|s| s.at == *at)),
            None => best_slot(cfs, need),
        };
        let Some(slot) = slot else {
            checks.add(
                "Filament",
                Verdict::Fail,
                format!("No loaded CFS slot is set for {}.", describe(need)),
            );
            continue;
        };
        slot_checks(need, slot, checks);
        picked.push((need.tool, slot.clone()));
    }
    amounts(job, &picked, checks);
    (picked.len() == job.tools.len()).then_some(picked)
}

/// The slot with this material and the nearest color.
fn best_slot<'a>(cfs: &'a Cfs, need: &ToolNeed) -> Option<&'a Slot> {
    let want = need.material.as_deref()?;
    cfs.feed_slots()
        .filter(|s| same_material(&s.material, want))
        .min_by_key(|s| color_gap(s.color.as_deref(), need.color.as_deref()))
}

fn color_gap(a: Option<&str>, b: Option<&str>) -> i32 {
    let rgb = |c: Option<&str>| {
        let n = i32::from_str_radix(c?.trim_start_matches('#'), 16).ok()?;
        Some([n >> 16, (n >> 8) & 255, n & 255])
    };
    match (rgb(a), rgb(b)) {
        (Some(a), Some(b)) => a.iter().zip(b).map(|(x, y)| (x - y).pow(2)).sum(),
        _ => i32::MAX,
    }
}

/// `PLA` and `PLA+` are one material; `PLA` and `PLA-CF` are not.
fn same_material(a: &str, b: &str) -> bool {
    let plain = |m: &str| {
        m.to_ascii_uppercase()
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '+')
            .collect::<String>()
    };
    !a.trim().is_empty() && plain(a) == plain(b)
}

fn describe(need: &ToolNeed) -> String {
    let material = need.material.as_deref().unwrap_or("unknown material");
    match &need.color {
        Some(color) => format!(
            "filament {} ({material}, {color})",
            u16::from(need.tool) + 1
        ),
        None => format!("filament {} ({material})", u16::from(need.tool) + 1),
    }
}

fn slot_checks(need: &ToolNeed, slot: &Slot, checks: &mut Checks) {
    let color = slot.color.as_deref().unwrap_or("no color");
    let pair = format!(
        "{} from {}: {} {color}",
        describe(need),
        slot.at,
        slot.material
    );
    let matches = need
        .material
        .as_deref()
        .is_some_and(|m| same_material(&slot.material, m));
    if !matches {
        checks.add(
            "Material",
            Verdict::Fail,
            format!("{pair}. The materials don't match."),
        );
        return;
    }
    let out_of_range = need.nozzle_temp.filter(|t| {
        slot.min_temp.is_some_and(|min| min > 0.0 && *t < min)
            || slot.max_temp.is_some_and(|max| max > 0.0 && *t > max)
    });
    match out_of_range {
        Some(t) => checks.add(
            "Material",
            Verdict::Fail,
            format!("{pair}. The file prints at {t:.0} °C, outside what that spool takes."),
        ),
        None => checks.add("Material", Verdict::Pass, pair),
    }
}

/// Grams with room for purging.
fn with_purge(grams: f32, tools: usize) -> f32 {
    let changes = if tools > 1 { PURGE_PER_CHANGE_G } else { 0.0 };
    grams * PURGE + changes
}

/// Whether each slot holds enough, counting every filament that shares it.
fn amounts(job: &JobFacts, picked: &[(u8, Slot)], checks: &mut Checks) {
    let mut done: Vec<SlotRef> = Vec::new();
    for (_, slot) in picked {
        if done.contains(&slot.at) {
            continue;
        }
        done.push(slot.at);
        let need: Option<f32> = picked
            .iter()
            .filter(|(_, s)| s.at == slot.at)
            .map(|(tool, _)| job.tools.iter().find(|t| t.tool == *tool)?.grams)
            .sum();
        let Some(need) = need.map(|g| with_purge(g, job.tools.len())) else {
            checks.add(
                "Filament left",
                Verdict::Confirm,
                format!(
                    "The file doesn't say how much it needs. {} has enough.",
                    slot.at
                ),
            );
            continue;
        };
        // Only an RFID spool's share is measured; a typed-in one is a guess.
        let left = slot
            .percent
            .filter(|_| slot.state == super::SlotState::Rfid)
            .map(|p| p / 100.0 * SPOOL_G);
        match left {
            Some(left) if left < need => checks.add(
                "Filament left",
                Verdict::Fail,
                format!(
                    "{} has about {left:.0} g and the print needs about {need:.0} g with purging.",
                    slot.at
                ),
            ),
            Some(left) => checks.add(
                "Filament left",
                Verdict::Pass,
                format!(
                    "{} has about {left:.0} g; the print needs about {need:.0} g with purging.",
                    slot.at
                ),
            ),
            None => checks.add(
                "Filament left",
                Verdict::Confirm,
                format!("{} has at least {need:.0} g left.", slot.at),
            ),
        }
    }
}

fn spool_holder(cfs: Option<&Cfs>, job: Option<&JobFacts>, checks: &mut Checks) {
    let Some(job) = job else {
        checks.add(
            "Material",
            Verdict::Confirm,
            "What this file needs can't be read. The right filament is loaded, and enough of it.",
        );
        return;
    };
    if job.tools.len() > 1 {
        checks.add(
            "Material",
            Verdict::Fail,
            format!(
                "The file uses {} filaments and the spool holder feeds one.",
                job.tools.len()
            ),
        );
        return;
    }
    let need = &job.tools[0];
    let holder = cfs
        .and_then(Cfs::spool_holder)
        .filter(|s| !s.material.is_empty());
    match holder {
        Some(slot) => slot_checks(need, slot, checks),
        None => checks.add(
            "Material",
            Verdict::Confirm,
            format!("{} is on the spool holder and loaded.", describe(need)),
        ),
    }
    let grams = need.grams.map(|g| with_purge(g, 1));
    checks.add(
        "Filament left",
        Verdict::Confirm,
        match grams {
            Some(g) => format!("The spool has at least {g:.0} g left."),
            None => "The spool has enough left.".to_string(),
        },
    );
}
