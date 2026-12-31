//! How prints turned out, as the person said, and what that says about a
//! filament. A rating sits on its job. When an old job is let go, its rating
//! moves to [`Ledger::rated`], so what was learned stays.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{edit, same, Job, Ledger, SlotAt, Spool};
use crate::creality::JobEnd;

/// Ratings kept from jobs no longer listed.
const RATED_KEPT: usize = 500;
/// Newest ratings that count for one filament, so a problem that was solved
/// fades as good prints follow it.
const RECENT: usize = 10;
/// This many consecutive `Great` ratings on the newest prints for a
/// filament+printer marks older failures as resolved.
const RESOLVED_STREAK: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Great,
    Stringing,
    Adhesion,
    SupportMarks,
    Warping,
    FusedJoints,
    PoorOverhangs,
    UnderExtrusion,
    OverExtrusion,
    LayerShift,
    Spaghetti,
}

impl Outcome {
    pub fn words(self) -> &'static str {
        match self {
            Self::Great => "great",
            Self::Stringing => "stringing",
            Self::Adhesion => "bed adhesion trouble",
            Self::SupportMarks => "support marks",
            Self::Warping => "warping",
            Self::FusedJoints => "fused joints",
            Self::PoorOverhangs => "poor overhangs",
            Self::UnderExtrusion => "under-extrusion",
            Self::OverExtrusion => "over-extrusion",
            Self::LayerShift => "layer shift",
            Self::Spaghetti => "spaghetti",
        }
    }

    /// Mechanical/extruder outcomes stay scoped to the printer that produced
    /// them; material-inherent warping carries across printers.
    pub fn is_printer_scoped(self) -> bool {
        !matches!(self, Self::Warping)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RatingSource {
    #[default]
    User,
    Vision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rating {
    pub outcome: Outcome,
    pub at_ms: u64,
    #[serde(default)]
    pub source: RatingSource,
}

/// One filament of a rated print.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RatedFilament {
    /// The spool it came off, when that is known.
    pub spool: Option<String>,
    pub material: String,
    pub color: String,
}

/// The rating of a job no longer listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rated {
    #[serde(flatten)]
    pub rating: Rating,
    #[serde(default)]
    pub printer: Option<String>,
    pub filaments: Vec<RatedFilament>,
}

/// A filament about to print, as far as anything knows it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wanted<'a> {
    /// The saved printer.
    pub printer: Option<&'a str>,
    pub slot: Option<SlotAt>,
    pub material: &'a str,
    pub color: Option<&'a str>,
}

/// What past prints say about one filament.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PastPrints {
    /// The spool, or the material when no single spool fits.
    pub filament: String,
    /// How often each came up in the newest prints.
    pub seen: BTreeMap<Outcome, usize>,
    /// Weighted warping score (`2` per same-printer warp, `1` per cross-printer warp).
    pub warping_weight: usize,
    /// Outcomes in `seen` that include at least one Vision Guard detection.
    pub vision_outcomes: BTreeSet<Outcome>,
}

impl PastPrints {
    pub fn times(&self, outcome: Outcome) -> usize {
        self.seen.get(&outcome).copied().unwrap_or(0)
    }

    /// Effective weight for ranking/sizing an outcome. For `Warping`, same-printer
    /// warps carry weight 2 and cross-printer warps carry weight 1 (falling back to
    /// `times * 2` if constructed directly without `warping_weight`).
    pub fn weight(&self, outcome: Outcome) -> usize {
        match outcome {
            Outcome::Warping if self.warping_weight > 0 => self.warping_weight,
            Outcome::Warping => self.times(Outcome::Warping) * 2,
            other => self.times(other),
        }
    }
}

/// Save how a print turned out. `None` takes the answer back.
pub fn rate(
    config_dir: &Path,
    printer: &str,
    job: &str,
    outcome: Option<Outcome>,
    now_ms: u64,
) -> Result<(), String> {
    edit(config_dir, |ledger| {
        let found = ledger
            .jobs
            .iter_mut()
            .find(|j| same(&j.printer, printer) && j.job.key == job)
            .ok_or("That print isn't in the history any more.")?;
        if found.job.end == JobEnd::Running {
            return Err("That print is still running. Say how it went once it ends.".into());
        }
        if found.rating.map(|r| (r.outcome, r.source)) != outcome.map(|o| (o, RatingSource::User)) {
            found.rating = outcome.map(|outcome| Rating {
                outcome,
                at_ms: now_ms,
                source: RatingSource::User,
            });
        }
        Ok(())
    })
}

fn base_name(s: &str) -> &str {
    s.trim().rsplit(['/', '\\']).next().unwrap_or(s.trim())
}

fn file_fits(job: &Job, want: &str) -> bool {
    same(&job.job.file, want)
        || same(&job.job.name, want)
        || same(base_name(&job.job.file), base_name(want))
        || same(base_name(&job.job.name), base_name(want))
}

/// Result of trying to attach a Vision Guard outcome to a ledger job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionIngest {
    /// The matching active job was tagged.
    Recorded,
    /// No matching active job is in the ledger yet — retry later.
    Pending,
    /// A person already rated the matching job — do not retry or overwrite.
    Skipped,
}

/// Tag the matching *active* job on `printer` with a Vision Guard outcome
/// (`source: RatingSource::Vision`). Never falls back to an older completed
/// print of the same file name; callers should retry [`VisionIngest::Pending`]
/// until the live job reaches the ledger.
pub fn record_vision_outcome(
    config_dir: &Path,
    printer: &str,
    file: Option<&str>,
    outcome: Outcome,
    now_ms: u64,
) -> Result<VisionIngest, String> {
    edit(config_dir, |ledger| {
        let want_file = file.map(str::trim).filter(|f| !f.is_empty());
        let newest = |pred: &dyn Fn(&Job) -> bool| -> Option<usize> {
            ledger
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| same(&j.printer, printer) && pred(j))
                .max_by_key(|(_, j)| j.job.started)
                .map(|(idx, _)| idx)
        };
        // Only the live print. File-name equality alone does not identify a job,
        // so never tag an arbitrarily old completed reprint of the same file.
        let target = if let Some(want) = want_file {
            newest(&|j| j.job.end == JobEnd::Running && file_fits(j, want))
        } else {
            newest(&|j| j.job.end == JobEnd::Running)
        };
        let Some(idx) = target else {
            return Ok(VisionIngest::Pending);
        };
        let found = &mut ledger.jobs[idx];
        if found.rating.is_some_and(|r| r.source == RatingSource::User) {
            return Ok(VisionIngest::Skipped);
        }
        found.rating = Some(Rating {
            outcome,
            at_ms: now_ms,
            source: RatingSource::Vision,
        });
        Ok(VisionIngest::Recorded)
    })
}

impl Ledger {
    /// A job's rating with its printer and filaments. A printer that didn't say the
    /// material leaves it to the spool the print came off.
    fn rated(&self, job: &Job) -> Option<Rated> {
        let filaments = job.spent.iter().map(|used| {
            let spool = used.taken.as_ref().map(|t| t.spool.clone());
            let said = used.need.material.clone();
            let material = said.filter(|m| !m.trim().is_empty()).or_else(|| {
                let of = self.spools.iter().find(|s| Some(&s.id) == spool.as_ref());
                of.map(|s| s.material.clone())
            });
            RatedFilament {
                material: material.unwrap_or_default(),
                color: used.need.color.clone().unwrap_or_default(),
                spool,
            }
        });
        let printer = (!job.printer.trim().is_empty()).then(|| job.printer.clone());
        Some(Rated {
            rating: job.rating?,
            printer,
            filaments: filaments.collect(),
        })
    }

    /// Keep the ratings of jobs about to be let go.
    pub(super) fn keep_ratings(&mut self, gone: &[Job]) {
        let kept: Vec<Rated> = gone.iter().filter_map(|j| self.rated(j)).collect();
        self.rated.extend(kept);
        self.rated.sort_by_key(|r| r.rating.at_ms);
        let extra = self.rated.len().saturating_sub(RATED_KEPT);
        self.rated.drain(..extra);
    }

    /// The one spool a filament about to print can be.
    fn spool_for(&self, wanted: &Wanted<'_>) -> Option<&Spool> {
        let mut fits: Vec<&Spool> = self
            .spools
            .iter()
            .filter(|s| wanted.printer.is_none_or(|p| same(&s.printer, p)))
            .filter(|s| wanted.slot.is_none() || s.slot == wanted.slot)
            .filter(|s| same(&s.material, wanted.material))
            .collect();
        if fits.len() > 1 {
            fits.retain(|s| wanted.color.is_some_and(|c| same(c, &s.color)));
        }
        match fits[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// How prints with a filament turned out. Warping comes with the material,
    /// so every spool and printer counts (weighted higher on the same printer).
    /// Mechanical and extruder outcomes stay scoped to the printer when both
    /// are known. Three consecutive `Great` ratings mark older failures resolved.
    pub fn past_prints(&self, wanted: &Wanted<'_>) -> PastPrints {
        let spool = self.spool_for(wanted);
        self.past(wanted.printer, spool, wanted.material, wanted.color)
    }

    /// [`Self::past_prints`] for a spool in the ledger.
    pub fn past_of(&self, spool: &Spool) -> PastPrints {
        let printer = (!spool.printer.trim().is_empty()).then_some(spool.printer.as_str());
        let color = Some(spool.color.as_str()).filter(|c| !c.is_empty());
        self.past(printer, Some(spool), &spool.material, color)
    }

    fn past(
        &self,
        printer: Option<&str>,
        spool: Option<&Spool>,
        material: &str,
        color: Option<&str>,
    ) -> PastPrints {
        let of_material = |f: &RatedFilament| same(&f.material, material);
        let this_one = |f: &RatedFilament| {
            let came_off = f
                .spool
                .as_ref()
                .and_then(|id| self.spools.iter().find(|s| s.id == *id));
            if let (Some(spool), Some(other)) = (spool, came_off) {
                let named = !spool.name.is_empty();
                return spool.id == other.id
                    || (named
                        && same(&spool.name, &other.name)
                        && same(&spool.vendor, &other.vendor)
                        && same(&spool.material, &other.material));
            }
            let clash = color.is_some_and(|c| !f.color.is_empty() && !same(c, &f.color));
            of_material(f) && !clash
        };
        let same_printer = |r: &Rated| match (printer, r.printer.as_deref()) {
            (Some(want), Some(have)) => same(want, have),
            _ => true,
        };
        let mut all: Vec<Rated> = self.jobs.iter().filter_map(|j| self.rated(j)).collect();
        all.extend(self.rated.iter().cloned());
        all.sort_by_key(|r| std::cmp::Reverse(r.rating.at_ms));

        let scoped: Vec<&Rated> = all
            .iter()
            .filter(|r| same_printer(r) && r.filaments.iter().any(this_one))
            .take(RECENT)
            .collect();
        // Newest-first: index of the first rating older than the newest
        // RESOLVED_STREAK of Greats. Failures at/after that index stay resolved
        // even when a newer unrelated failure lands after the streak.
        let resolved_from = (scoped.len() >= RESOLVED_STREAK)
            .then(|| {
                (0..=scoped.len() - RESOLVED_STREAK).find(|&i| {
                    scoped[i..i + RESOLVED_STREAK]
                        .iter()
                        .all(|r| r.rating.outcome == Outcome::Great)
                })
            })
            .flatten()
            .map(|i| i + RESOLVED_STREAK);
        let resolved_before_ms = resolved_from.map(|i| scoped[i - 1].rating.at_ms);

        let mut seen = BTreeMap::new();
        let mut vision_outcomes = BTreeSet::new();
        for (i, r) in scoped.iter().enumerate() {
            let outcome = r.rating.outcome;
            if outcome == Outcome::Great {
                *seen.entry(outcome).or_insert(0) += 1;
            } else if outcome.is_printer_scoped() && resolved_from.is_none_or(|cutoff| i < cutoff) {
                *seen.entry(outcome).or_insert(0) += 1;
                if r.rating.source == RatingSource::Vision {
                    vision_outcomes.insert(outcome);
                }
            }
        }

        let mut same_warps = 0usize;
        let mut other_warps = 0usize;
        for r in all
            .iter()
            .filter(|r| r.filaments.iter().any(of_material))
            .take(RECENT)
        {
            if r.rating.outcome == Outcome::Warping {
                let older_than_streak = resolved_before_ms.is_some_and(|ms| r.rating.at_ms < ms);
                if older_than_streak {
                    continue;
                }
                if same_printer(r) {
                    same_warps += 1;
                } else {
                    other_warps += 1;
                }
                if r.rating.source == RatingSource::Vision {
                    vision_outcomes.insert(Outcome::Warping);
                }
            }
        }
        let warping_weight = same_warps * 2 + other_warps;
        let warping_count = same_warps + other_warps.div_ceil(2);
        if warping_count > 0 {
            seen.insert(Outcome::Warping, warping_count);
        }

        let named = spool.map(|s| {
            let name = if s.name.is_empty() {
                &s.material
            } else {
                &s.name
            };
            [s.vendor.as_str(), name.as_str()]
                .join(" ")
                .trim()
                .to_string()
        });
        PastPrints {
            filament: named.unwrap_or_else(|| material.trim().to_string()),
            seen,
            warping_weight,
            vision_outcomes,
        }
    }
}
