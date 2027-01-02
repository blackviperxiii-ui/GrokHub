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
        let soft = materials.iter().any(|m| crate::print3d::safety::is_soft(m));
        if soft || opt_out {
            Self::Off
        } else {
            Self::On
        }
    }

    /// `enableSelfTest` on the wire.
    pub fn wire(self) -> u8 {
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

    /// Each slicer tool the file uses and the CFS slot that feeds it. Tools
    /// can skip numbers. Empty when the print does not feed from the CFS.
    pub fn tool_slots(&self) -> &[(u8, Slot)] {
        match &self.plan {
            Plan::Cfs { slots, .. } => slots,
            _ => &[],
        }
    }

    /// The CFS slots to watch once the print runs; `None` when it does not
    /// feed from the CFS.
    pub fn slot_plan(&self) -> Option<SlotPlan> {
        let slots = self.tool_slots();
        (!slots.is_empty()).then(|| SlotPlan {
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

/// A warning when the file was sliced for another model than this printer.
/// Both names come from the catalog, so nothing a file says reaches the card.
fn other_model(print: &Fingerprint, job: Option<&JobFacts>) -> Option<String> {
    let (sliced, here) = (job?.printer_model.as_deref()?, print.model.as_deref()?);
    let catalog = crate::print3d::ProfileRegistry::bundled().ok()?;
    let (sliced, here) = (catalog.model_of(sliced)?, catalog.model_of(here)?);
    (!crate::print3d::profiles::same_hardware(sliced, here)).then(|| {
        format!("This file was sliced for a {sliced}, but this printer is a {here}. It may not print correctly.")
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
        if let Some(warning) = other_model(&snap.fingerprint, job.as_ref()) {
            checks.add("Printer model", Verdict::Confirm, warning);
        }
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
            let soft = SelfTest::for_job(&materials, false) == SelfTest::Off;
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
            let note = match &plan {
                Plan::Cfs { .. } | Plan::Spool { .. } => Some(match self_test {
                    SelfTest::On => "Printer calibration requested",
                    SelfTest::Off if manual_pa => "Printer calibration off: measured pressure advance",
                    SelfTest::Off if soft => "Printer calibration off: soft filament",
                    SelfTest::Off => "Printer calibration off: disabled for this job",
                }),
                Plan::Moonraker if snap.fingerprint.model.as_deref().is_some_and(|model|
                    model.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word.eq_ignore_ascii_case("K2") || word.eq_ignore_ascii_case("F008"))
                ) => Some("Starting through Moonraker/Fluidd doesn't run this printer's pre-print calibration."),
                _ => None,
            };
            if let Some(note) = note {
                checks.add("Calibration", Verdict::Pass, note);
            }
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
        .filter(|s| !s.unread() && same_material(&s.material, want))
        .min_by_key(|s| color_gap(s.color.as_deref(), need.color.as_deref()))
}

/// Auto-mapped CFS slot suggestion for one slicer tool / painted filament.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotSuggestion {
    pub tool: u8,
    pub slot: Option<SlotRef>,
    pub slot_label: Option<String>,
    pub material_match: bool,
    pub color_distance: Option<i32>,
    pub warning: Option<String>,
}

/// Suggest the best loaded CFS slot (A1–A4, etc.) for each filament in `tools`.
/// A slot the printer can't read (`?`) is never suggested.
/// Prefers matching material and nearest color, spreading ties across unused slots.
/// When no matching material is loaded, falls back to the nearest loaded color with
/// `material_match: false` and a warning.
pub fn suggest_cfs_mapping(cfs: &Cfs, tools: &[ToolNeed]) -> Vec<SlotSuggestion> {
    let loaded: Vec<&Slot> = cfs.feed_slots().filter(|s| !s.unread()).collect();
    let none_loaded = if cfs.feed_slots().next().is_some() {
        "The loaded CFS slots show ?, so the printer can't say what is in them."
    } else {
        "No loaded CFS slots available."
    };
    let mut used: Vec<SlotRef> = Vec::new();
    let mut suggestions = Vec::with_capacity(tools.len());

    for need in tools {
        let Some(&first) = loaded.first() else {
            suggestions.push(SlotSuggestion {
                tool: need.tool,
                slot: None,
                slot_label: None,
                material_match: false,
                color_distance: None,
                warning: Some(none_loaded.into()),
            });
            continue;
        };

        let want = need.material.as_deref().filter(|m| !m.trim().is_empty());
        let matching: Vec<&&Slot> = match want {
            Some(mat) => loaded
                .iter()
                .filter(|s| same_material(&s.material, mat))
                .collect(),
            None => loaded.iter().collect(),
        };

        let (chosen, material_match, warning) = if let Some(&&slot) =
            matching.iter().min_by_key(|&&s| {
                (
                    color_gap(s.color.as_deref(), need.color.as_deref()),
                    u8::from(used.contains(&s.at)),
                    s.at,
                )
            }) {
            (slot, want.is_some(), None)
        } else {
            let slot = loaded
                .iter()
                .copied()
                .min_by_key(|s| {
                    (
                        color_gap(s.color.as_deref(), need.color.as_deref()),
                        u8::from(used.contains(&s.at)),
                        s.at,
                    )
                })
                .unwrap_or(first);
            let label = slot.at.label();
            let warn = match want {
                Some(mat) => format!(
                    "No loaded {mat} spool in CFS; nearest slot is {label} ({})",
                    slot.material
                ),
                None => format!("Filament material unknown; nearest slot is {label}"),
            };
            (slot, false, Some(warn))
        };

        used.push(chosen.at);
        let gap = color_gap(chosen.color.as_deref(), need.color.as_deref());
        suggestions.push(SlotSuggestion {
            tool: need.tool,
            slot: Some(chosen.at),
            slot_label: Some(chosen.at.label()),
            material_match,
            color_distance: (gap != i32::MAX).then_some(gap),
            warning,
        });
    }

    suggestions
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
    if slot.unread() {
        checks.add(
            "Material",
            Verdict::Fail,
            format!(
                "{} ({}) shows ?, so the printer can't read its spool. What it lists may be left over from the spool before. Set the filament on the printer or in Printers, then check again.",
                slot.at.label(),
                slot.at
            ),
        );
        return;
    }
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
        .filter(|s| !s.material.is_empty() && !s.unread());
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

/// A resin file selected in the Halot workspace. The bytes are the ones the
/// user approved, even if the file on disk changes afterwards.
#[derive(Debug)]
pub struct HalotFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl HalotFile {
    pub fn new(name: String, bytes: Vec<u8>) -> Result<Self, String> {
        super::halot::validate_file(&name, &bytes).map_err(|e| e.to_string())?;
        Ok(Self { name, bytes })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HalotAction {
    Upload,
    UploadAndStart,
    Start,
    Pause,
    Stop,
}

impl HalotAction {
    pub fn uploads(self) -> bool {
        matches!(self, Self::Upload | Self::UploadAndStart)
    }

    pub fn starts(self) -> bool {
        matches!(self, Self::UploadAndStart | Self::Start)
    }

    /// Starting or stopping a print needs a second click. An upload on its
    /// own and a pause run on the first one.
    pub fn needs_confirmation(self) -> bool {
        matches!(self, Self::UploadAndStart | Self::Start | Self::Stop)
    }
}

/// What the user ticked on the confirmation card. An upload on its own and a
/// pause have no card: the click is the approval, and neither moves the printer.
#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HalotConfirmation {
    #[serde(default)]
    pub vat_film_plate: bool,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug)]
enum HalotPlan {
    Upload {
        file: std::sync::Arc<HalotFile>,
        receipt: Receipt,
    },
    Start(Receipt),
    Control(super::Action),
}

/// A checked Halot action waiting for one approval.
#[derive(Debug)]
pub struct HalotDraft {
    target: Target,
    seen: Snapshot,
    action: HalotAction,
    plan: HalotPlan,
    shown: Instant,
    checks: Vec<Check>,
}

#[derive(Debug)]
pub struct HalotOutcome {
    /// The printer confirmed the whole upload.
    pub uploaded: bool,
    pub error: Option<super::ControlError>,
}

pub const HALOT_OVERWRITE_WARNING: &str = "On CL-60 / Halot One, uploading deletes all existing .cxdlp, .cxline and .bak files in the transfer directory. Other Halot printers may replace a file with the same name. This printer does not list its files.";

impl HalotDraft {
    /// Check the printer and the file. Writes nothing to the printer.
    pub fn prepare(
        target: Target,
        action: HalotAction,
        file: Option<std::sync::Arc<HalotFile>>,
        uploaded: Option<&str>,
    ) -> Result<Self, String> {
        if matches!(target.link, Link::Usb { .. }) {
            return Err("Halot resin printers connect over the network.".into());
        }
        let seen = super::snapshot(&target)?;
        if seen.fingerprint.bucket != Bucket::Halot {
            return Err("That printer is not a Halot resin printer.".into());
        }
        let mut checks = Vec::new();
        let plan = match action {
            HalotAction::Upload | HalotAction::UploadAndStart | HalotAction::Start => {
                let name = if action.uploads() {
                    file.as_ref()
                        .map(|f| f.name.clone())
                        .ok_or_else(|| "Choose a resin file first.".to_string())?
                } else {
                    uploaded
                        .map(str::to_string)
                        .ok_or_else(|| "Upload a resin file to this printer first.".to_string())?
                };
                let checked = preflight(
                    &target,
                    PreflightAsk {
                        file: name.clone(),
                        ..PreflightAsk::default()
                    },
                )?;
                checks = checked.checks;
                let receipt = checked.receipt.ok_or_else(|| {
                    let failed: Vec<String> = checks
                        .iter()
                        .filter(|c| c.verdict == Verdict::Fail)
                        .map(|c| format!("{}: {}", c.what, c.detail))
                        .collect();
                    format!("The printer can't take this file now. {}", failed.join(" "))
                })?;
                if !seen.fingerprint.same_printer(receipt.printer().1) {
                    return Err("The printer changed during the checks. Check it again.".into());
                }
                if action.uploads() {
                    let file = file.ok_or_else(|| "Choose a resin file first.".to_string())?;
                    for c in &mut checks {
                        if c.what == "File" {
                            c.verdict = Verdict::Pass;
                            c.detail =
                                format!("{name} ({} bytes) will be uploaded.", file.bytes.len());
                        }
                    }
                    if name.to_ascii_lowercase().ends_with(".ctb") {
                        checks.push(Check {
                            what: "Format",
                            verdict: Verdict::Confirm,
                            detail: "This printer's firmware reads .ctb files.".into(),
                        });
                    }
                    HalotPlan::Upload { file, receipt }
                } else {
                    HalotPlan::Start(receipt)
                }
            }
            HalotAction::Pause | HalotAction::Stop => {
                let command = if action == HalotAction::Pause {
                    super::Action::Pause
                } else {
                    super::Action::Cancel
                };
                super::allowed(&command, &seen).map_err(|e| e.to_string())?;
                checks.push(Check {
                    what: "Printer",
                    verdict: Verdict::Pass,
                    detail: match &seen.telemetry.file {
                        Some(file) => format!("It is {}: {file}.", seen.telemetry.state.label()),
                        None => format!("It is {}.", seen.telemetry.state.label()),
                    },
                });
                HalotPlan::Control(command)
            }
        };
        Ok(Self {
            target,
            seen,
            action,
            plan,
            shown: Instant::now(),
            checks,
        })
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn action(&self) -> HalotAction {
        self.action
    }

    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    pub fn file(&self) -> Option<&str> {
        match &self.plan {
            HalotPlan::Upload { receipt, .. } | HalotPlan::Start(receipt) => Some(receipt.file()),
            HalotPlan::Control(_) => self.seen.telemetry.file.as_deref(),
        }
    }

    pub fn expired(&self) -> bool {
        self.shown.elapsed() > super::TAP_TTL
    }

    /// Run the approved action once. Nothing is retried.
    pub fn run(
        self,
        confirmation: HalotConfirmation,
        progress: &mut dyn FnMut(usize, usize),
    ) -> HalotOutcome {
        use super::{ActionPermit, ControlError, Pace, StartPermit, UserTap};

        let failed = |error| HalotOutcome {
            uploaded: false,
            error: Some(error),
        };
        let done = |uploaded, result: Result<super::Sent, ControlError>| HalotOutcome {
            uploaded,
            error: result.err(),
        };
        if self.expired() {
            return failed(ControlError::refused(
                "the approval is too old. Ask again with the printer as it is now",
            ));
        }
        if self.action.starts() && !confirmation.vat_film_plate {
            return failed(ControlError::refused(
                "confirm that the vat has resin, the film is intact, and the last print is off the plate",
            ));
        }
        if self.action == HalotAction::UploadAndStart && !confirmation.overwrite {
            return failed(ControlError::refused(
                "confirm that existing files on the printer may be deleted or replaced",
            ));
        }
        let shown = self.shown;
        match self.plan {
            HalotPlan::Upload { file, receipt } => {
                let now = match super::snapshot(&self.target) {
                    Ok(now) => now,
                    Err(e) => return failed(ControlError::not_sent(e)),
                };
                if !receipt.printer().1.same_printer(&now.fingerprint) {
                    return failed(ControlError::refused(
                        "the printer that answered is not the one that was approved",
                    ));
                }
                if !now.telemetry.state.ready() {
                    return failed(ControlError::refused(format!(
                        "the printer is {}",
                        now.telemetry.state.label()
                    )));
                }
                let Link::Lan { ip, ports } = &self.target.link else {
                    return failed(ControlError::refused(
                        "Halot resin printers connect over the network",
                    ));
                };
                if let Err(e) = super::halot::upload_with_progress(
                    *ip,
                    ports.halot,
                    self.target.key.as_deref(),
                    &file.name,
                    &file.bytes,
                    progress,
                ) {
                    return failed(e);
                }
                if self.action == HalotAction::Upload {
                    return HalotOutcome {
                        uploaded: true,
                        error: None,
                    };
                }
                // The transfer may have taken longer than the first checks
                // last. The user's approval covered this upload and this
                // start; read the printer again before starting.
                let fresh = preflight(
                    &self.target,
                    PreflightAsk {
                        file: file.name.clone(),
                        ..PreflightAsk::default()
                    },
                );
                let fresh = match fresh {
                    Ok(Preflight {
                        receipt: Some(fresh),
                        ..
                    }) if receipt.printer().1.same_printer(fresh.printer().1) => fresh,
                    Ok(Preflight {
                        receipt: Some(_), ..
                    }) => {
                        return HalotOutcome {
                            uploaded: true,
                            error: Some(ControlError::refused(
                                "the printer that answered is not the one that was approved",
                            )),
                        }
                    }
                    Ok(checked) => {
                        let failed: Vec<String> = checked
                            .checks
                            .iter()
                            .filter(|c| c.verdict == Verdict::Fail)
                            .map(|c| format!("{}: {}", c.what, c.detail))
                            .collect();
                        return HalotOutcome {
                            uploaded: true,
                            error: Some(ControlError::refused(format!(
                                "the printer can't start now. {}",
                                failed.join(" ")
                            ))),
                        };
                    }
                    Err(e) => {
                        return HalotOutcome {
                            uploaded: true,
                            error: Some(ControlError::not_sent(e)),
                        }
                    }
                };
                let tap = UserTap::on_card(Instant::now());
                done(
                    true,
                    StartPermit::new(fresh, tap)
                        .and_then(|permit| super::start(permit, Pace::default(), &|| false)),
                )
            }
            HalotPlan::Start(receipt) => done(
                false,
                StartPermit::new(receipt, UserTap::on_card(shown))
                    .and_then(|permit| super::start(permit, Pace::default(), &|| false)),
            ),
            HalotPlan::Control(command) => done(
                false,
                ActionPermit::new(self.target, self.seen, command, UserTap::on_card(shown))
                    .and_then(|permit| super::act(permit, Pace::default(), &|| false)),
            ),
        }
    }
}
