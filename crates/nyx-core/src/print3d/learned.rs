//! What past prints with a filament change about the next one. These are picks
//! like any other: the safety checks run over them, and what the person set
//! stays.

use super::profiles::{SettingKey as K, SettingValue};
use super::recommend::Picker;
use crate::print_ledger::{Outcome, PastPrints};

/// A problem that keeps coming back moves a setting this many steps at most.
const STEPS: usize = 3;
const BRIM_MM: f64 = 5.0;
const WIDE_BRIM_MM: f64 = 8.0;

fn prints(times: usize) -> String {
    match times {
        1 => "on a recent print".into(),
        n => format!("on {n} recent prints"),
    }
}

/// What was learned, in a line for each filament with a problem.
pub(super) fn notes<'a>(past: impl Iterator<Item = &'a PastPrints>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in past {
        let troubles: Vec<String> = p
            .seen
            .iter()
            .filter(|(outcome, _)| **outcome != Outcome::Great)
            .map(|(outcome, times)| format!("{} {}", outcome.words(), prints(*times)))
            .collect();
        if troubles.is_empty() {
            continue;
        }
        let note = format!(
            "{} had {}, so this tune allows for it.",
            p.filament,
            troubles.join(" and ")
        );
        if !out.contains(&note) {
            out.push(note);
        }
    }
    out
}

/// Additive preference notes derived from decayed AI-review decisions.
/// Never alters deterministic baseline picks in [`Picker::learn`].
pub(super) fn preference_notes(
    prefs: &[crate::print_ledger::SettingPreferenceSummary],
) -> Vec<String> {
    let mut out = Vec::new();
    for pref in prefs {
        if pref.resolved_by_great {
            out.push(format!(
                "Earlier skips for {} cleared after 3 consecutive great prints.",
                pref.setting.label()
            ));
        } else if !pref.suppress_directions.is_empty() {
            out.push(format!(
                "Previously skipped {} ({}) — won't repeat without new geometry or intent.",
                pref.setting.label(),
                pref.suppress_directions.join(", ")
            ));
        } else if pref.accepted_count > pref.skipped_count && pref.score > 0.25 {
            out.push(format!(
                "Previously accepted suggestions for {} on this printer and filament.",
                pref.setting.label()
            ));
        }
    }
    out
}

impl Picker<'_> {
    /// The filament with the most of one problem, and how many steps to take.
    fn worst(&self, outcome: Outcome) -> Option<(String, usize)> {
        let past = self.job.filaments.iter().map(|f| &f.past);
        let worst = past.max_by_key(|p| p.times(outcome))?;
        let times = worst.times(outcome);
        let why = format!(
            "{} had {} {}",
            worst.filament,
            outcome.words(),
            prints(times)
        );
        (times > 0).then(|| (why, times.min(STEPS)))
    }

    /// Lean away from what went wrong before with these filaments.
    pub(super) fn learn(&mut self) {
        let materials = self.job.profiles.materials();
        // A filament setting goes to every filament of the job, so it only
        // moves when they are all the same.
        let alike = materials.windows(2).all(|pair| pair[0] == pair[1]);
        if let Some((seen, steps)) = self.worst(Outcome::Stringing).filter(|_| alike) {
            let own = self.number(K::Retraction);
            let now = own.or_else(|| self.job.profiles.printer_retraction());
            if let Some(now) = now.filter(|mm| *mm > 0.0) {
                let more = now * (1.0 + 0.2 * steps as f64);
                let why =
                    format!("{seen}. Pulling back further before a move leaves less to ooze.");
                self.at_least(K::Retraction, (more * 20.0).round() / 20.0, &why);
            }
            self.set(
                K::Wipe,
                true,
                format!("{seen}. Wiping the nozzle on the part before a move breaks the string."),
            );
        }
        if let Some((seen, steps)) = self.worst(Outcome::Adhesion) {
            self.brim(
                BRIM_MM,
                &format!("{seen}. A brim gives the first layer more to hold on to."),
            );
            if let Some(now) = self.number(K::BedTemp).filter(|t| alike && *t > 0.0) {
                let why = format!("{seen}. A warmer bed grips the first layer better.");
                self.at_least(K::BedTemp, now + 5.0 * steps.min(2) as f64, &why);
            }
        }
        if let Some((seen, _)) = self.worst(Outcome::Warping) {
            self.brim(
                WIDE_BRIM_MM,
                &format!("{seen}. A wide brim holds the corners down."),
            );
        }
        let supported = self.now(K::Supports).is_some_and(|v| v.is_on())
            || self
                .job
                .analysis
                .is_some_and(|a| a.overhangs.unsupported_area_mm2 > 25.0);
        if let Some((seen, steps)) = self.worst(Outcome::SupportMarks).filter(|_| supported) {
            let layer = self.picked_number(K::LayerHeight);
            if let (Some(gap), Some(layer)) = (self.number(K::SupportGap), layer) {
                let more = gap + layer * steps.min(2) as f64;
                let why =
                    format!("{seen}. A bigger gap lets supports come off with less left behind.");
                self.at_least(K::SupportGap, (more * 100.0).round() / 100.0, &why);
            }
        }
    }

    fn brim(&mut self, width: f64, why: &str) {
        if let Some(a) = self.job.analysis {
            if a.joints.print_in_place || a.joints.articulated {
                if a.joints.print_in_place {
                    let note = "Skipped learned brim on this print-in-place model so moving joints don't fuse. Clean the bed or raise the first-layer bed temperature instead.".to_string();
                    if !self.learned_notes.contains(&note) {
                        self.learned_notes.push(note);
                    }
                }
                return;
            }
        }
        let now = self.now(K::BrimType);
        let sure = now.as_ref().and_then(SettingValue::choice);
        // "auto" may still leave it out.
        if !matches!(sure, Some("outer" | "ears")) {
            self.set(K::BrimType, "outer", why);
        }
        self.at_least(K::BrimWidth, width, why);
    }
}
