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
/// This many great prints in a row mean what went wrong before is solved.
const SOLVED: usize = 3;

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
            Self::PoorOverhangs => "rough overhangs",
            Self::UnderExtrusion => "under-extrusion",
            Self::OverExtrusion => "over-extrusion",
            Self::LayerShift => "layer shifts",
            Self::Spaghetti => "spaghetti",
        }
    }
}

/// Who gave a rating.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RatingSource {
    /// The person said so, or agreed with what Vision Guard saw.
    #[default]
    User,
    /// Vision Guard saw it on the camera, and the person hasn't answered yet.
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
    /// The saved printer it ran on. `None` for a rating kept before printers
    /// were, which then counts on every printer.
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

/// What past prints say about one filament on one printer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PastPrints {
    /// The spool, or the material when no single spool fits.
    pub filament: String,
    /// How often each came up in the newest prints. A problem that three
    /// great prints in a row followed is solved, and no longer in here.
    pub seen: BTreeMap<Outcome, usize>,
    /// How much of the warping in `seen` was on this printer. The rest was on
    /// another one, which says less about this one.
    pub warped_here: usize,
    /// The problems in `seen` that Vision Guard reported at least once and
    /// the person hasn't answered.
    pub by_vision: BTreeSet<Outcome>,
}

impl PastPrints {
    pub fn times(&self, outcome: Outcome) -> usize {
        self.seen.get(&outcome).copied().unwrap_or(0)
    }
}

/// Save how a print turned out. `None` takes the answer back, also what Vision
/// Guard saw on a print that still runs. The same answer as Vision Guard's
/// makes it the person's.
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
        if outcome.is_some() && found.job.end == JobEnd::Running {
            return Err("That print is still running. Say how it went once it ends.".into());
        }
        found.rating = match (found.rating, outcome) {
            (Some(was), Some(outcome)) if was.outcome == outcome => Some(Rating {
                source: RatingSource::User,
                ..was
            }),
            (_, outcome) => outcome.map(|outcome| Rating {
                outcome,
                at_ms: now_ms,
                source: RatingSource::User,
            }),
        };
        Ok(())
    })
}

/// Note what Vision Guard saw go wrong on the print a printer is running, for
/// the person to agree with or clear. `file` is the print's file as the
/// printer names it, when known. An answer the print already has stays. False
/// when the ledger has no such running print yet.
pub fn detect(
    config_dir: &Path,
    printer: &str,
    file: Option<&str>,
    outcome: Outcome,
    now_ms: u64,
) -> Result<bool, String> {
    edit(config_dir, |ledger| {
        let running = ledger
            .jobs
            .iter_mut()
            .filter(|j| same(&j.printer, printer) && j.job.end == JobEnd::Running)
            .filter(|j| file.is_none_or(|f| same_file(f, &j.job.file) || same_file(f, &j.job.name)))
            .max_by_key(|j| j.job.started);
        let Some(found) = running else {
            return Ok(false);
        };
        found.rating.get_or_insert(Rating {
            outcome,
            at_ms: now_ms,
            source: RatingSource::Vision,
        });
        Ok(true)
    })
}

/// Whether two names are one sliced file. One list gives the path and another
/// only the name.
fn same_file(a: &str, b: &str) -> bool {
    let name = |path: &str| {
        let file = path.trim().rsplit(['/', '\\']).next().unwrap_or_default();
        file.to_lowercase()
    };
    !name(a).is_empty() && name(a) == name(b)
}

impl Ledger {
    /// A job's rating with its filaments. A printer that didn't say the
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
        Some(Rated {
            rating: job.rating?,
            printer: Some(job.printer.trim().to_string()).filter(|p| !p.is_empty()),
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

    /// How prints with a filament turned out on the printer about to print.
    /// What a machine does to a print, such as strings, a poor first layer or
    /// a shifted layer, counts where it happened only: a long feed tube that
    /// strings says nothing about a printer without one. Warping comes with the
    /// material, so every spool of it counts on every printer.
    pub fn past_prints(&self, wanted: &Wanted<'_>) -> PastPrints {
        let spool = self.spool_for(wanted);
        self.past(spool, wanted.printer, wanted.material, wanted.color)
    }

    /// [`Self::past_prints`] for a spool in the ledger, on the printer it is on.
    pub fn past_of(&self, spool: &Spool) -> PastPrints {
        let color = Some(spool.color.as_str()).filter(|c| !c.is_empty());
        let printer = Some(spool.printer.as_str()).filter(|p| !p.trim().is_empty());
        self.past(Some(spool), printer, &spool.material, color)
    }

    fn past(
        &self,
        spool: Option<&Spool>,
        printer: Option<&str>,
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
        // A rating or a job that names no printer counts on each.
        let here = |r: &Rated| match (printer, r.printer.as_deref()) {
            (Some(wanted), Some(on)) => same(wanted, on),
            _ => true,
        };
        let mut all: Vec<Rated> = self.jobs.iter().filter_map(|j| self.rated(j)).collect();
        all.extend(self.rated.iter().cloned());
        all.sort_by_key(|r| std::cmp::Reverse(r.rating.at_ms));
        let own: Vec<&Rated> = all
            .iter()
            .filter(|r| here(r) && r.filaments.iter().any(this_one))
            .take(RECENT)
            .collect();
        let great = |r: &&Rated| r.rating.outcome == Outcome::Great;
        // What went wrong before these is solved.
        let solved = own.len() >= SOLVED && own[..SOLVED].iter().all(great);
        let mut seen = BTreeMap::new();
        let mut by_vision = BTreeSet::new();
        let mut count = |rating: Rating| {
            *seen.entry(rating.outcome).or_insert(0) += 1;
            if rating.source == RatingSource::Vision {
                by_vision.insert(rating.outcome);
            }
        };
        for rated in own.iter().filter(|r| !solved || great(r)) {
            if rated.rating.outcome != Outcome::Warping {
                count(rated.rating);
            }
        }
        let since = own.first().filter(|_| solved).map(|r| r.rating.at_ms);
        let mut warped_here = 0;
        let of_it = all.iter().filter(|r| r.filaments.iter().any(of_material));
        for rated in of_it.take(RECENT) {
            let newer = since.is_none_or(|at| rated.rating.at_ms > at);
            if rated.rating.outcome == Outcome::Warping && newer {
                count(rated.rating);
                warped_here += usize::from(here(rated));
            }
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
            warped_here,
            by_vision,
        }
    }
}
