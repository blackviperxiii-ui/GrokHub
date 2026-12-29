//! How prints turned out, as the person said, and what that says about a
//! filament. A rating sits on its job. When an old job is let go, its rating
//! moves to [`Ledger::rated`], so what was learned stays.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{edit, same, Job, Ledger, SlotAt, Spool};
use crate::creality::JobEnd;

/// Ratings kept from jobs no longer listed.
const RATED_KEPT: usize = 500;
/// Newest ratings that count for one filament, so a problem that was solved
/// fades as good prints follow it.
const RECENT: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Great,
    Stringing,
    Adhesion,
    SupportMarks,
    Warping,
}

impl Outcome {
    pub fn words(self) -> &'static str {
        match self {
            Self::Great => "great",
            Self::Stringing => "stringing",
            Self::Adhesion => "bed adhesion trouble",
            Self::SupportMarks => "support marks",
            Self::Warping => "warping",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rating {
    pub outcome: Outcome,
    pub at_ms: u64,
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
}

impl PastPrints {
    pub fn times(&self, outcome: Outcome) -> usize {
        self.seen.get(&outcome).copied().unwrap_or(0)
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
        if found.rating.map(|r| r.outcome) != outcome {
            found.rating = outcome.map(|outcome| Rating {
                outcome,
                at_ms: now_ms,
            });
        }
        Ok(())
    })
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
    /// so every spool of it counts. The rest is about the one filament.
    pub fn past_prints(&self, wanted: &Wanted<'_>) -> PastPrints {
        let spool = self.spool_for(wanted);
        self.past(spool, wanted.material, wanted.color)
    }

    /// [`Self::past_prints`] for a spool in the ledger.
    pub fn past_of(&self, spool: &Spool) -> PastPrints {
        let color = Some(spool.color.as_str()).filter(|c| !c.is_empty());
        self.past(Some(spool), &spool.material, color)
    }

    fn past(&self, spool: Option<&Spool>, material: &str, color: Option<&str>) -> PastPrints {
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
        let mut all: Vec<Rated> = self.jobs.iter().filter_map(|j| self.rated(j)).collect();
        all.extend(self.rated.iter().cloned());
        all.sort_by_key(|r| std::cmp::Reverse(r.rating.at_ms));
        let newest = |fits: &dyn Fn(&RatedFilament) -> bool| -> Vec<Outcome> {
            all.iter()
                .filter(|r| r.filaments.iter().any(fits))
                .take(RECENT)
                .map(|r| r.rating.outcome)
                .collect()
        };
        let mut seen = BTreeMap::new();
        for outcome in newest(&this_one) {
            if outcome != Outcome::Warping {
                *seen.entry(outcome).or_insert(0) += 1;
            }
        }
        let warped = newest(&of_material);
        let warped = warped.iter().filter(|o| **o == Outcome::Warping).count();
        if warped > 0 {
            seen.insert(Outcome::Warping, warped);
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
        }
    }
}
