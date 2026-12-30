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
/// Each time joints fused, the first layer pulls in this much more.
const FOOT_STEP_MM: f64 = 0.05;
/// The most the first layer pulls in for fused joints.
const FOOT_MAX_MM: f64 = 0.3;
/// Enough to lift the nozzle over a curled edge.
const HOP_MM: f64 = 0.4;
/// A problem no setting here corrects.
const NO_SETTING: Outcome = Outcome::OverExtrusion;

fn prints(times: usize) -> String {
    match times {
        1 => "on a recent print".into(),
        n => format!("on {n} recent prints"),
    }
}

/// `a, b and c`.
fn listed(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// What was learned about one filament.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub(super) text: String,
    /// Some of it is what Vision Guard saw, and the person hasn't answered.
    pub(super) by_vision: bool,
}

/// What was learned, in a line for each filament with a problem.
pub(super) fn notes<'a>(past: impl Iterator<Item = &'a PastPrints>) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    for p in past {
        let said = |outcome: Outcome| {
            let seen = if p.by_vision.contains(&outcome) {
                " (seen by Vision Guard)"
            } else {
                ""
            };
            format!("{} {}{seen}", outcome.words(), prints(p.times(outcome)))
        };
        let troubles: Vec<String> = p
            .seen
            .keys()
            .filter(|outcome| !matches!(**outcome, Outcome::Great | NO_SETTING))
            .map(|outcome| said(*outcome))
            .collect();
        let untuned = (p.times(NO_SETTING) > 0).then(|| said(NO_SETTING));
        let name = &p.filament;
        let text = match (troubles.is_empty(), untuned) {
            (true, None) => continue,
            (false, None) => format!(
                "{name} had {}, so this tune allows for it.",
                listed(&troubles)
            ),
            (true, Some(untuned)) => {
                format!("{name} had {untuned}, which no setting here corrects: calibrate its flow.")
            }
            (false, Some(untuned)) => format!(
                "{name} had {}, so this tune allows for it. It also had {untuned}, which no setting here corrects: calibrate its flow.",
                listed(&troubles)
            ),
        };
        if !out.iter().any(|n| n.text == text) {
            out.push(Note {
                text,
                by_vision: !p.by_vision.is_empty(),
            });
        }
    }
    out
}

/// Whether more cooling is safe for a material. The others split between
/// layers or lift at the corners when they cool fast.
fn cools_freely(material: &str) -> bool {
    let material = material.trim().to_ascii_uppercase();
    ["PLA", "PETG", "PCTG", "TPU"]
        .iter()
        .any(|family| material.starts_with(family))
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

    /// Bodies that print joined, which a brim or a squashed first layer fuses.
    fn jointed(&self) -> bool {
        let joints = self.job.analysis.map(|a| &a.joints);
        joints.is_some_and(|j| j.print_in_place || j.tightest_gap_mm.is_some())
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
        if let Some((seen, _)) = self.worst(Outcome::Spaghetti) {
            self.brim(
                BRIM_MM,
                &format!("{seen}. A part that stays on the bed doesn't turn into loose strands, and a brim holds it there."),
            );
        }
        if let Some((seen, _)) = self.worst(Outcome::Warping) {
            // Warping on another printer says less about this one.
            let here = self.job.filaments.iter().any(|f| f.past.warped_here > 0);
            if here {
                self.brim(
                    WIDE_BRIM_MM,
                    &format!("{seen}. A wide brim holds the corners down."),
                );
            } else {
                self.brim(
                    BRIM_MM,
                    &format!("{seen} on another printer. A brim holds the corners down."),
                );
            }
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
        if let Some((seen, steps)) = self.worst(Outcome::PoorOverhangs) {
            self.set(
                K::OverhangSlowdown,
                true,
                format!("{seen}. Slower overhangs have time to cool before the next layer lands."),
            );
            let fan = self.picked_number(K::PartFan);
            let cool = alike && materials.iter().all(|m| cools_freely(m));
            if let Some(now) = fan.filter(|_| cool) {
                let more = (now + 10.0 * steps as f64).min(100.0).round();
                let why = format!("{seen}. More cooling sets an overhang before it droops.");
                self.at_least(K::PartFan, more, &why);
            }
            self.slow(
                K::OuterWallSpeed,
                120.0 - 20.0 * steps as f64,
                &format!(
                    "{seen}. A slower outer wall lays an overhang down instead of dragging it."
                ),
            );
        }
        if let Some((seen, steps)) = self.worst(Outcome::LayerShift) {
            let why =
                format!("{seen}. Slower walls jolt the printer less, so its belts don't skip.");
            self.slow(K::OuterWallSpeed, 150.0 - 30.0 * steps as f64, &why);
            self.slow(K::InnerWallSpeed, 200.0 - 40.0 * steps as f64, &why);
            // Lifting the nozzle is the same fix for every filament of the job.
            self.at_least(
                K::ZHop,
                HOP_MM,
                &format!(
                    "{seen}. Lifting the nozzle on a move keeps it from hitting a curled edge."
                ),
            );
        }
        if let Some((seen, steps)) = self.worst(Outcome::UnderExtrusion).filter(|_| alike) {
            if let Some(now) = self.picked_number(K::MaxFlow) {
                let less = (now * (1.0 - 0.1 * steps as f64) * 10.0).round() / 10.0;
                let why =
                    format!("{seen}. A lower flow gives the nozzle time to melt what it pushes.");
                self.slow(K::MaxFlow, less, &why);
            }
        }
        if let Some((seen, steps)) = self.worst(Outcome::FusedJoints).filter(|_| self.jointed()) {
            let now = self.picked_number(K::ElephantFoot).unwrap_or(0.0);
            let more = (now + FOOT_STEP_MM * steps as f64).min(FOOT_MAX_MM);
            let why =
                format!("{seen}. Pulling the first layer in further keeps it out of the gaps.");
            if more > now {
                self.set(K::ElephantFoot, (more * 100.0).round() / 100.0, &why);
            }
            self.set(
                K::BrimType,
                "none",
                format!("{seen}. A brim would bridge the gaps and fuse them again."),
            );
        }
    }

    /// Hold a speed or a flow to `most`, also below what was already picked.
    fn slow(&mut self, key: K, most: f64, why: &str) {
        if self.picked_number(key).is_none_or(|now| now > most) {
            self.set(key, most, why);
        }
    }

    /// Add a brim, unless it would fuse joints that print in place.
    fn brim(&mut self, width: f64, why: &str) {
        if self.jointed() {
            return;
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

#[cfg(test)]
#[path = "learned_tests.rs"]
mod tests;
