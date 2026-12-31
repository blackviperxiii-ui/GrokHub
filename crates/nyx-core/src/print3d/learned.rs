//! What past prints with a filament change about the next one. These are picks
//! like any other: the safety checks run over them, and what the person set
//! stays.

use super::profiles::{brim_by_default, SettingKey as K, SettingValue};
use super::recommend::{fan_cap_for_materials, Picker};
use crate::print_ledger::{Outcome, PastPrints};

/// A problem that keeps coming back moves a setting this many steps at most.
const STEPS: usize = 3;
const BRIM_MM: f64 = 5.0;
const WIDE_BRIM_MM: f64 = 8.0;
const ELEPHANT_FOOT_STEP_MM: f64 = 0.05;
const ELEPHANT_FOOT_MAX_MM: f64 = 0.30;
const ZHOP_LEARNED_MM: f64 = 0.4;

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
            .map(|(outcome, times)| {
                if p.vision_outcomes.contains(outcome) {
                    format!(
                        "{} (detected by Vision Guard) {}",
                        outcome.words(),
                        prints(*times)
                    )
                } else {
                    format!("{} {}", outcome.words(), prints(*times))
                }
            })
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

    /// Weighted warping across printers (2 per same-printer warp, 1 per other printer).
    fn worst_warping(&self) -> Option<(String, usize)> {
        let past = self.job.filaments.iter().map(|f| &f.past);
        let worst = past.max_by_key(|p| p.weight(Outcome::Warping))?;
        let weight = worst.weight(Outcome::Warping);
        let times = worst.times(Outcome::Warping);
        let why = format!(
            "{} had {} {}",
            worst.filament,
            Outcome::Warping.words(),
            prints(times.max(1))
        );
        (weight > 0).then_some((why, weight))
    }

    /// Lean away from what went wrong before with these filaments.
    ///
    /// Hard bans: never write XY compensation (`XyContour` / `XyHole`), never write
    /// slicer pressure advance, never disable printer self-calibration, and never add
    /// a learned brim to a print-in-place or articulated model.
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
        if let Some((seen, weight)) = self.worst_warping() {
            let width = if weight >= 2 { WIDE_BRIM_MM } else { BRIM_MM };
            self.brim(
                width,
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
        if let Some((seen, steps)) = self.worst(Outcome::FusedJoints) {
            self.learn_fused_joints(&seen, steps);
        }
        if let Some((seen, steps)) = self.worst(Outcome::PoorOverhangs) {
            self.learn_poor_overhangs(&seen, steps, &materials, alike);
        }
        if let Some((seen, steps)) = self.worst(Outcome::LayerShift) {
            self.learn_layer_shift(&seen, steps, alike);
        }
        if let Some((seen, _)) = self.worst(Outcome::Spaghetti) {
            self.brim(
                BRIM_MM,
                &format!("{seen}. A {BRIM_MM} mm brim improves first-layer grip and reduces mid-print detachment."),
            );
            if self.job.analysis.is_some_and(|a| {
                a.overhangs.unsupported_area_mm2 > 25.0
                    && !a.joints.print_in_place
                    && !a.joints.articulated
            }) {
                self.note_learned(
                    "Spaghetti on a recent print plus overhangs on this plate — double-check bed grip and supports before starting.".into(),
                );
            }
        }
        if self.worst(Outcome::UnderExtrusion).is_some() {
            self.note_learned(
                "Under-extrusion was recorded recently — check for a partial clog, filament dry state, or extruder tension.".into(),
            );
        }
        if self.worst(Outcome::OverExtrusion).is_some() {
            self.note_learned(
                "Over-extrusion was recorded recently — check filament flow ratio calibration."
                    .into(),
            );
        }
    }

    fn learn_fused_joints(&mut self, seen: &str, steps: usize) {
        if self.job.profiles.has_raft() {
            self.note_adjusted(
                "Skipped Elephant foot compensation: a raft is enabled, so first-layer elephant-foot compensation has no effect.".into(),
            );
            self.note_learned(
                "Skipped Elephant foot compensation for fused joints because a raft is enabled."
                    .into(),
            );
            return;
        }
        let Some(analysis) = self.job.analysis else {
            self.note_adjusted(
                "Skipped Elephant foot compensation: model geometry analysis is unavailable to verify joint gaps.".into(),
            );
            self.note_learned(
                "Elephant foot compensation was left unchanged because model geometry couldn't be measured to check joint gaps.".into(),
            );
            return;
        };
        let gap = analysis
            .joints
            .tightest_gap_mm
            .or(analysis.joints.smallest_layer1_gap_mm);
        if let Some(gap_mm) = gap {
            let current = self.picked_number(K::ElephantFoot).unwrap_or(0.0);
            let target = ((current + ELEPHANT_FOOT_STEP_MM * steps as f64)
                .min(ELEPHANT_FOOT_MAX_MM)
                * 100.0)
                .round()
                / 100.0;
            if target > current + 1e-9 {
                let why = format!(
                    "{seen}. Measured tightest joint gap is {gap_mm:.2} mm; raising Elephant foot compensation to {target:.2} mm (max 0.30 mm) helps keep first-layer joints free."
                );
                self.at_least(K::ElephantFoot, target, &why);
            } else {
                self.note_adjusted(format!(
                    "Elephant foot compensation stayed at {current:.2} mm (already at or above the 0.30 mm learned cap; measured tightest joint gap is {gap_mm:.2} mm)."
                ));
            }
            self.set(
                K::BrimType,
                "none",
                format!("{seen}. Leaving Brim off keeps the {gap_mm:.2} mm joint gaps open."),
            );
        } else if analysis.joints.print_in_place || analysis.joints.articulated {
            self.set(
                K::BrimType,
                "none",
                format!("{seen}. Leaving Brim off keeps moving joint clearances open."),
            );
            self.note_adjusted(
                "Skipped Elephant foot compensation increase: no tightest joint gap measurement was available on this plate.".into(),
            );
        } else {
            self.note_adjusted(
                "Skipped Elephant foot compensation increase: no joint gaps were measured on this plate.".into(),
            );
        }
    }

    fn learn_poor_overhangs(
        &mut self,
        seen: &str,
        steps: usize,
        materials: &[String],
        alike: bool,
    ) {
        self.set(
            K::OverhangSlowdown,
            true,
            format!("{seen}. Turning Slow down for overhangs on gives overhanging perimeters time to cool."),
        );
        let speed_cap = match steps {
            1 => 100.0,
            2 => 80.0,
            _ => 60.0,
        };
        self.at_most(
            K::OuterWallSpeed,
            speed_cap,
            &format!(
                "{seen}. Capping Outer wall speed at {speed_cap} mm/s helps overhangs stay crisp."
            ),
        );
        if !alike {
            return;
        }
        if materials.iter().any(|m| brim_by_default(m)) {
            self.note_adjusted(
                "Skipped raising Part cooling fan for poor overhangs: warping-prone material keeps low cooling.".into(),
            );
            return;
        }
        let cap = fan_cap_for_materials(self, materials)
            .unwrap_or(100.0)
            .floor();
        if let Some(now) = self.picked_number(K::PartFan) {
            let wanted = (now + 10.0 * steps as f64).round();
            let target = wanted.min(cap).round();
            if target > now + 1e-9 {
                let why = format!(
                    "{seen}. Raising Part cooling fan to {target}% (capped at {cap}%) cools overhangs faster."
                );
                self.at_least(K::PartFan, target, &why);
            }
            if wanted > cap + 1e-9 {
                self.note_adjusted(format!(
                    "Part cooling fan stayed at most {cap}% (active profile and material fan band) instead of {wanted}% for poor overhangs."
                ));
            }
        } else {
            let wanted = (70.0 + 10.0 * steps as f64).round();
            let target = wanted.min(cap).round();
            let why = format!(
                "{seen}. Setting Part cooling fan to {target}% (capped at {cap}%) cools overhangs faster."
            );
            self.at_least(K::PartFan, target, &why);
            if wanted > cap + 1e-9 {
                self.note_adjusted(format!(
                    "Part cooling fan stayed at most {cap}% (active profile and material fan band) instead of {wanted}% for poor overhangs."
                ));
            }
        }
    }

    fn learn_layer_shift(&mut self, seen: &str, steps: usize, alike: bool) {
        let outer_cap = match steps {
            1 => 120.0,
            2 => 90.0,
            _ => 70.0,
        };
        let inner_cap = match steps {
            1 => 150.0,
            2 => 120.0,
            _ => 90.0,
        };
        self.at_most(
            K::OuterWallSpeed,
            outer_cap,
            &format!(
                "{seen}. Capping Outer wall speed at {outer_cap} mm/s lowers gantry acceleration and shift risk."
            ),
        );
        self.at_most(
            K::InnerWallSpeed,
            inner_cap,
            &format!(
                "{seen}. Capping Inner wall speed at {inner_cap} mm/s lowers gantry acceleration and shift risk."
            ),
        );
        if alike {
            self.at_least(
                K::ZHop,
                ZHOP_LEARNED_MM,
                &format!(
                    "{seen}. Enabling a 0.4 mm Z hop lifts the nozzle over printed parts to avoid collisions."
                ),
            );
        }
    }

    fn brim(&mut self, width: f64, why: &str) {
        if let Some(a) = self.job.analysis {
            if a.joints.print_in_place || a.joints.articulated {
                if a.joints.print_in_place {
                    let note = "Skipped learned brim on this print-in-place model so moving joints don't fuse. Clean the bed or raise the first-layer bed temperature instead.".to_string();
                    self.note_learned(note);
                    self.note_adjusted(
                        "Skipped Brim: print-in-place models cannot use a learned brim without risking fused joints.".into(),
                    );
                } else {
                    self.note_adjusted(
                        "Skipped Brim: articulated models cannot use a learned brim without risking fused joints.".into(),
                    );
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

#[cfg(test)]
#[path = "learned_tests.rs"]
mod tests;
