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
            if crate::learn::events::started() {
                let subj = crate::learn::events::hash_subject("print", &format!("{printer}:{job}"));
                let ctx = crate::learn::events::EventContext::from_live(
                    crate::learn::events::Surface::PrintLab,
                    crate::learn::events::LaneTag::Unknown,
                    now_ms,
                );
                let (ev_outcome, value) = match outcome {
                    Some(Outcome::Great) => (Some(true), 1.0),
                    Some(_) => (Some(false), 0.0),
                    None => (None, 0.0),
                };
                let okind = if outcome.is_some() {
                    crate::learn::events::OutcomeKind::Explicit
                } else {
                    crate::learn::events::OutcomeKind::Censored
                };
                crate::learn::events::record_event(crate::learn::events::EventRecord {
                    at_ms: now_ms,
                    kind: crate::learn::events::EventKind::PrintRated,
                    subject: subj.clone(),
                    context: ctx,
                    origin: crate::learn::events::EventOrigin::UserTyped,
                    correlation_id: Some(format!("print:{subj}")),
                    value,
                    outcome: ev_outcome,
                    outcome_kind: Some(okind),
                    weight: crate::learn::sequence::WEIGHT_EXPLICIT,
                    dedupe_key: Some(format!("print-rate:{subj}:{now_ms}")),
                });
            }
        }
        Ok(())
    })
}

/// Clear learned print ratings while preserving spools, resins, printer config,
/// and physical print job history needed for safety.
pub fn forget_learned_ratings(config_dir: &Path) -> Result<(), String> {
    if !config_dir.join(super::LEDGER_FILE).exists() {
        return Ok(());
    }
    edit(config_dir, |ledger| {
        ledger.rated.clear();
        for job in &mut ledger.jobs {
            job.rating = None;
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

    /// Persisted setting pins for one printer and model.
    pub fn pins_for(&self, printer: &str, model: &str) -> Vec<SettingPin> {
        self.setting_pins
            .iter()
            .filter(|p| same(&p.printer, printer) && same(&p.model, model))
            .cloned()
            .collect()
    }

    /// Decayed AI-review preference summary strictly scoped to one printer and filament.
    /// Half-life is 5 newer decisions. Three consecutive `Great` prints after an older
    /// negative preference resolve that negative signal.
    pub fn ai_review_preferences(
        &self,
        printer: &str,
        filament_preset: &str,
        material: &str,
        spool: Option<&str>,
    ) -> Vec<SettingPreferenceSummary> {
        let mut matching: Vec<&AiReviewDecision> = self
            .ai_reviews
            .iter()
            .filter(|d| {
                same(&d.printer, printer) && filament_matches(d, filament_preset, material, spool)
            })
            .collect();
        if matching.is_empty() {
            return Vec::new();
        }
        // Newest first for recency decay.
        matching.sort_by_key(|d| std::cmp::Reverse(d.at_ms));

        let recent_great_after = |since_ms: u64| -> usize {
            let mut rated: Vec<(u64, Outcome)> = self
                .jobs
                .iter()
                .filter(|j| same(&j.printer, printer))
                .filter_map(|j| {
                    let rating = j.rating?;
                    let used_mat = j.spent.iter().any(|u| {
                        let mat_ok = u
                            .need
                            .material
                            .as_deref()
                            .is_some_and(|m| same(m, material));
                        let spool_ok = spool
                            .is_some_and(|s| u.taken.as_ref().is_some_and(|t| same(&t.spool, s)));
                        mat_ok || spool_ok
                    });
                    used_mat.then_some((rating.at_ms, rating.outcome))
                })
                .filter(|(at, _)| *at >= since_ms)
                .collect();
            rated.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            rated
                .iter()
                .take_while(|(_, o)| *o == Outcome::Great)
                .count()
        };

        let job_outcome = |job_id: &str| -> Option<Outcome> {
            self.jobs
                .iter()
                .find(|j| {
                    same(&j.printer, printer) && (j.job.key == job_id || j.job.name == job_id)
                })
                .and_then(|j| j.rating.map(|r| r.outcome))
        };

        let mut by_key: BTreeMap<
            crate::print3d::profiles::SettingKey,
            Vec<(usize, &AiReviewDecision)>,
        > = BTreeMap::new();
        for (age_idx, decision) in matching.iter().enumerate() {
            by_key
                .entry(decision.setting)
                .or_default()
                .push((age_idx, *decision));
        }

        let mut summaries = Vec::new();
        for (setting, rows) in by_key {
            let mut score = 0.0_f64;
            let mut accepted_count = 0usize;
            let mut skipped_count = 0usize;
            let mut skip_dirs: BTreeMap<String, usize> = BTreeMap::new();
            let mut last_skip_ms: Option<u64> = None;

            for (age_idx, d) in &rows {
                let mut weight = 0.5_f64.powf(*age_idx as f64 / PREFERENCE_HALF_LIFE_DECISIONS);
                if d.accepted {
                    accepted_count += 1;
                    if let Some(job_id) = d.sliced_job_id.as_deref() {
                        match job_outcome(job_id) {
                            Some(Outcome::Great) => weight *= 1.25,
                            Some(_) => weight *= 0.5,
                            None => {}
                        }
                    }
                    score += weight;
                } else {
                    skipped_count += 1;
                    last_skip_ms = Some(last_skip_ms.map_or(d.at_ms, |m| m.max(d.at_ms)));
                    let dir = change_direction(d.from.as_ref(), &d.to);
                    *skip_dirs.entry(dir).or_insert(0) += 1;
                    score -= weight;
                }
            }

            let resolved_by_great =
                last_skip_ms.is_some_and(|ms| recent_great_after(ms) >= RESOLVED_GREAT_STREAK);
            if resolved_by_great && score < 0.0 {
                score = 0.0;
            }
            let suppress_directions = if resolved_by_great {
                Vec::new()
            } else {
                skip_dirs
                    .into_iter()
                    .filter(|(_, count)| *count >= SUPPRESS_SKIP_THRESHOLD)
                    .map(|(dir, _)| dir)
                    .collect()
            };

            summaries.push(SettingPreferenceSummary {
                setting,
                score: (score * 1000.0).round() / 1000.0,
                accepted_count,
                skipped_count,
                suppress_directions,
                resolved_by_great,
            });
        }
        summaries
    }
}

/// Cap on persisted AI-review decisions per printer + filament pair.
pub const MAX_AI_REVIEWS_PER_PAIR: usize = 200;
/// Number of newer decisions that halve an older decision's weight.
pub const PREFERENCE_HALF_LIFE_DECISIONS: f64 = 5.0;
/// Consecutive `Great` prints that clear older negative preferences.
pub const RESOLVED_GREAT_STREAK: usize = 3;
/// Recent skips in the same setting + direction before suppressing repetition.
pub const SUPPRESS_SKIP_THRESHOLD: usize = 2;

/// Categorical confidence level. Deserializes from `"low" | "medium" | "high"` or
/// legacy numeric floats in `0.0..=1.0` (`>= 0.8` high, `>= 0.5` medium, else low).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfidenceLevel {
    Low,
    Medium,
    High,
}

impl ConfidenceLevel {
    pub fn from_score(score: f64) -> Result<Self, String> {
        if !score.is_finite() || !(0.0..=1.0).contains(&score) {
            return Err("Confidence score must be a finite number from 0 to 1.".into());
        }
        Ok(if score >= 0.8 {
            Self::High
        } else if score >= 0.5 {
            Self::Medium
        } else {
            Self::Low
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

impl<'de> Deserialize<'de> for ConfidenceLevel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, Visitor};

        struct ConfidenceVisitor;

        impl Visitor<'_> for ConfidenceVisitor {
            type Value = ConfidenceLevel;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("one of \"low\", \"medium\", \"high\", or a legacy number from 0 to 1")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "low" => Ok(ConfidenceLevel::Low),
                    "medium" => Ok(ConfidenceLevel::Medium),
                    "high" => Ok(ConfidenceLevel::High),
                    _ => Err(E::invalid_value(de::Unexpected::Str(value), &self)),
                }
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                ConfidenceLevel::from_score(value).map_err(E::custom)
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                ConfidenceLevel::from_score(value as f64).map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                ConfidenceLevel::from_score(value as f64).map_err(E::custom)
            }
        }

        deserializer.deserialize_any(ConfidenceVisitor)
    }
}

/// One persisted user decision (accepted or skipped/rejected) for an AI pre-slice suggestion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiReviewDecision {
    pub review_id: String,
    pub printer: String,
    #[serde(default)]
    pub spool: Option<String>,
    pub filament_preset: String,
    pub material: String,
    pub setting: crate::print3d::profiles::SettingKey,
    #[serde(default)]
    pub from: Option<crate::print3d::profiles::SettingValue>,
    pub to: crate::print3d::profiles::SettingValue,
    pub accepted: bool,
    pub confidence: ConfidenceLevel,
    pub model_source: String,
    #[serde(default)]
    pub intent: Option<String>,
    pub at_ms: u64,
    #[serde(default)]
    pub sliced_job_id: Option<String>,
}

/// A setting value pinned by the user for a printer and model so future tunes leave it alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingPin {
    pub printer: String,
    pub model: String,
    pub setting: crate::print3d::profiles::SettingKey,
    pub value: crate::print3d::profiles::SettingValue,
    pub at_ms: u64,
    #[serde(default)]
    pub review_id: Option<String>,
}

/// Decayed AI-review preference signal for one setting on a specific printer + filament.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingPreferenceSummary {
    pub setting: crate::print3d::profiles::SettingKey,
    /// Positive favors accepting proposals for this setting; negative favors skipping.
    pub score: f64,
    pub accepted_count: usize,
    pub skipped_count: usize,
    /// Directions (`"increase"`, `"decrease"`, `"set:<value>"`) repeatedly skipped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppress_directions: Vec<String>,
    #[serde(default)]
    pub resolved_by_great: bool,
}

fn filament_key(spool: Option<&str>, preset: &str, material: &str) -> String {
    if let Some(id) = spool.map(str::trim).filter(|s| !s.is_empty()) {
        format!("spool:{}", id.to_ascii_lowercase())
    } else {
        format!(
            "preset:{}|mat:{}",
            preset.trim().to_ascii_lowercase(),
            material.trim().to_ascii_lowercase()
        )
    }
}

fn filament_matches(
    d: &AiReviewDecision,
    filament_preset: &str,
    material: &str,
    spool: Option<&str>,
) -> bool {
    if let (Some(wanted), Some(saved)) = (
        spool.map(str::trim).filter(|s| !s.is_empty()),
        d.spool.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        return same(wanted, saved);
    }
    same(&d.filament_preset, filament_preset) && same(&d.material, material)
}

/// Direction label for duplicate-skip suppression.
pub fn change_direction(
    from: Option<&crate::print3d::profiles::SettingValue>,
    to: &crate::print3d::profiles::SettingValue,
) -> String {
    use crate::print3d::profiles::SettingValue;
    match (from, to) {
        (Some(SettingValue::Number(a)), SettingValue::Number(b)) if b > a => "increase".into(),
        (Some(SettingValue::Number(a)), SettingValue::Number(b)) if b < a => "decrease".into(),
        (_, SettingValue::Toggle(on)) => format!("set:{on}"),
        (_, SettingValue::Choice(choice)) => format!("set:{choice}"),
        (_, SettingValue::Number(n)) => format!("set:{n}"),
        (_, other) => format!("set:{}", serde_json::json!(other)),
    }
}

/// Atomically persist accepted/skipped AI-review decisions (idempotent by
/// `review_id`, `setting`, `printer`, and filament key). Caps each
/// `(printer, filament_key)` pair to [`MAX_AI_REVIEWS_PER_PAIR`] newest entries.
pub fn record_ai_review_decisions(
    config_dir: &Path,
    decisions: &[AiReviewDecision],
) -> Result<(), String> {
    if decisions.is_empty() {
        return Ok(());
    }
    edit(config_dir, |ledger| {
        for decision in decisions {
            let fkey = filament_key(
                decision.spool.as_deref(),
                &decision.filament_preset,
                &decision.material,
            );
            if let Some(existing) = ledger.ai_reviews.iter_mut().find(|d| {
                same(&d.review_id, &decision.review_id)
                    && d.setting == decision.setting
                    && same(&d.printer, &decision.printer)
                    && filament_key(d.spool.as_deref(), &d.filament_preset, &d.material) == fkey
            }) {
                let kept_job = existing.sliced_job_id.clone();
                *existing = decision.clone();
                if existing.sliced_job_id.is_none() {
                    existing.sliced_job_id = kept_job;
                }
            } else {
                ledger.ai_reviews.push(decision.clone());
            }
        }
        // Keep newest MAX_AI_REVIEWS_PER_PAIR per (printer, filament_key).
        ledger
            .ai_reviews
            .sort_by_key(|d| std::cmp::Reverse(d.at_ms));
        let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
        ledger.ai_reviews.retain(|d| {
            let key = (
                d.printer.trim().to_ascii_lowercase(),
                filament_key(d.spool.as_deref(), &d.filament_preset, &d.material),
            );
            let count = counts.entry(key).or_insert(0);
            if *count < MAX_AI_REVIEWS_PER_PAIR {
                *count += 1;
                true
            } else {
                false
            }
        });
        Ok(())
    })
}

/// Associate accepted/skipped decisions from `review_id` with a sliced job id.
pub fn link_ai_review_to_job(
    config_dir: &Path,
    review_id: &str,
    job_id: &str,
) -> Result<(), String> {
    if review_id.trim().is_empty() || job_id.trim().is_empty() {
        return Ok(());
    }
    edit(config_dir, |ledger| {
        for d in &mut ledger.ai_reviews {
            if same(&d.review_id, review_id) {
                d.sliced_job_id = Some(job_id.to_string());
            }
        }
        Ok(())
    })
}

/// Persist or update a setting pin for a `(printer, model, setting)` tuple.
pub fn save_setting_pin(config_dir: &Path, pin: SettingPin) -> Result<(), String> {
    edit(config_dir, |ledger| {
        if let Some(existing) = ledger.setting_pins.iter_mut().find(|p| {
            same(&p.printer, &pin.printer) && same(&p.model, &pin.model) && p.setting == pin.setting
        }) {
            *existing = pin;
        } else {
            ledger.setting_pins.push(pin);
        }
        Ok(())
    })
}

/// Remove a persisted setting pin for `(printer, model, setting)`.
pub fn remove_setting_pin(
    config_dir: &Path,
    printer: &str,
    model: &str,
    setting: crate::print3d::profiles::SettingKey,
) -> Result<(), String> {
    edit(config_dir, |ledger| {
        ledger.setting_pins.retain(|p| {
            !(same(&p.printer, printer) && same(&p.model, model) && p.setting == setting)
        });
        Ok(())
    })
}

/// Remove all persisted pins created by one AI review action (used by Undo).
pub fn remove_review_pins(config_dir: &Path, review_id: &str) -> Result<(), String> {
    if review_id.trim().is_empty() {
        return Ok(());
    }
    edit(config_dir, |ledger| {
        ledger
            .setting_pins
            .retain(|p| !p.review_id.as_deref().is_some_and(|r| same(r, review_id)));
        Ok(())
    })
}
