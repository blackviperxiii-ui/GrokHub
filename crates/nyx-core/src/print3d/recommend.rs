//! Settings for a goal, worked out from the model's shape, the filaments and
//! the printer. Each pick says why in plain words.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model_analysis::BRIDGE_MM;
use super::profiles::{brim_by_default, SettingKey, SettingValue};
use super::safety::{is_soft, Job};

/// What the person wants most from the print.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
    #[default]
    Balanced,
    Quality,
    Speed,
    Strength,
}

/// One value the AI chose, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    pub value: SettingValue,
    pub why: String,
}

pub type Picks = BTreeMap<SettingKey, Pick>;

/// Picks that differ from what the presets already say.
pub(super) struct Picker<'a> {
    pub(super) job: &'a Job<'a>,
    picks: Picks,
}

impl Picker<'_> {
    pub(super) fn now(&self, key: SettingKey) -> Option<SettingValue> {
        self.job.profiles.setting(key)
    }

    pub(super) fn number(&self, key: SettingKey) -> Option<f64> {
        self.now(key)?.number()
    }

    /// The value with what was already picked over the preset.
    pub(super) fn picked_number(&self, key: SettingKey) -> Option<f64> {
        let picked = self.picks.get(&key).and_then(|p| p.value.number());
        picked.or_else(|| self.number(key))
    }

    pub(super) fn set(
        &mut self,
        key: SettingKey,
        value: impl Into<SettingValue>,
        why: impl Into<String>,
    ) {
        let value = value.into();
        let fits = self.job.profiles.check_setting(key, &value).is_ok();
        if !fits {
            return;
        }
        if self.now(key).as_ref() == Some(&value) {
            // Back at the preset, so an earlier pick no longer holds.
            self.picks.remove(&key);
        } else {
            let why = why.into();
            self.picks.insert(key, Pick { value, why });
        }
    }

    pub(super) fn at_least(&mut self, key: SettingKey, least: f64, why: &str) {
        if self.picked_number(key).is_none_or(|now| now < least) {
            self.set(key, least, why);
        }
    }

    fn at_most(&mut self, key: SettingKey, most: f64, why: &str) {
        if self.picked_number(key).is_none_or(|now| now > most) {
            self.set(key, most, why);
        }
    }
}

/// A share of the nozzle, in whole hundredths of a millimetre.
fn of_nozzle(nozzle: f64, share: f64) -> f64 {
    (nozzle * share * 100.0).round() / 100.0
}

/// The settings for a goal, with what past prints taught. What a safety check
/// would add, such as supports and a brim, comes from [`Job::check`] and not
/// from here.
pub fn recommend(goal: Goal, job: &Job<'_>) -> Picks {
    let mut p = Picker {
        job,
        picks: Picks::new(),
    };
    pick_for(goal, &mut p);
    p.learn();
    p.picks
}

fn pick_for(goal: Goal, p: &mut Picker<'_>) {
    use SettingKey as K;
    let job = p.job;
    let nozzle = job.profiles.nozzle();
    let materials = job.profiles.materials();
    let soft = materials.iter().any(|m| is_soft(m));
    let close_fit = job.analysis.is_some_and(|a| {
        a.joints.print_in_place
            || a.joints.articulated
            || a.joints.tightest_gap_mm.is_some_and(|gap| gap < 0.4)
    });
    match goal {
        Goal::Balanced => {
            p.set(
                K::InfillPattern,
                "gyroid",
                "Gyroid is equally strong in every direction and never crosses its own lines, so the nozzle doesn't knock into it.",
            );
        }
        Goal::Quality => {
            p.at_most(
                K::LayerHeight,
                of_nozzle(nozzle, 0.3),
                "Thinner layers hide the lines and follow curves more closely.",
            );
            p.at_most(
                K::OuterWallSpeed,
                80.0,
                "A slower outer wall rings less at corners.",
            );
            if !close_fit {
                p.set(
                    K::WallOrder,
                    "innerOuterInner",
                    "The outer wall rests on an inner one and still lands before the last, which keeps it smooth and true to size.",
                );
            }
            p.set(
                K::Seam,
                "aligned",
                "One straight seam is easy to turn away from view.",
            );
        }
        Goal::Speed => {
            p.at_least(
                K::LayerHeight,
                of_nozzle(nozzle, 0.6),
                "Thicker layers mean fewer of them, which saves the most time.",
            );
            p.at_most(
                K::Infill,
                10.0,
                "Less infill prints faster and is enough for a part that carries no load.",
            );
            p.at_most(
                K::Walls,
                2.0,
                "Two walls are the fewest that still close cleanly.",
            );
        }
        Goal::Strength => {
            p.at_least(
                K::Walls,
                5.0,
                "Walls carry most of the load, so more of them add more strength than infill does.",
            );
            p.at_least(
                K::Infill,
                30.0,
                "Denser infill keeps the walls from buckling.",
            );
            p.set(
                K::InfillPattern,
                "gyroid",
                "Gyroid is equally strong in every direction.",
            );
            p.at_least(
                K::TopLayers,
                5.0,
                "More top layers spread a load over the infill.",
            );
            p.at_least(K::BottomLayers, 5.0, "More bottom layers stiffen the base.");
        }
    }
    if soft
        || materials
            .iter()
            .any(|m| m.to_ascii_uppercase().contains("PETG"))
    {
        p.set(
            K::AvoidCrossingWalls,
            true,
            "Keeping travel moves inside walls reduces visible strings.",
        );
    }
    if soft {
        p.at_most(
            K::OuterWallSpeed,
            30.0,
            "Soft filament stretches in the extruder when pushed fast.",
        );
        p.at_most(
            K::InnerWallSpeed,
            40.0,
            "Soft filament stretches in the extruder when pushed fast.",
        );
        p.set(
            K::Calibration,
            false,
            "Soft filament can smear the calibration lines and distort the measurement.",
        );
    }
    if materials.len() > 1 {
        if job.mixes_light_and_dark() {
            p.set(
                K::FlushIntoInfill,
                false,
                "The dark filament would show through the light one's walls.",
            );
        } else {
            p.set(
                K::FlushIntoInfill,
                true,
                "Color changes flush into infill nobody sees, so less goes to waste.",
            );
        }
        p.set(
            K::FlushIntoSupport,
            true,
            "Color changes flush into supports that come off anyway.",
        );
    }
    if materials.iter().any(|m| brim_by_default(m)) {
        p.at_most(
            K::PartFan,
            30.0,
            "ABS and ASA split between layers when they cool too fast.",
        );
    }
    let Some(a) = job.analysis else {
        return;
    };
    if close_fit {
        p.set(
            K::SupportOnBuildPlateOnly,
            true,
            "Starting supports on the plate keeps them out of moving joints.",
        );
        if p.now(K::WallOrder)
            .is_some_and(|order| order.choice() == Some("innerOuter"))
        {
            p.set(
                K::PreciseOuterWall,
                true,
                "With inner walls first, a precise outer wall helps preserve joint clearance.",
            );
        }
    }
    if goal == Goal::Quality && !soft && !close_fit && a.sloped_top_area_mm2 > 0.0 {
        p.set(
            K::ScarfSeam,
            "external",
            "A tapered seam makes the join less visible on curved surfaces.",
        );
    }
    if a.bridges.longest_mm > BRIDGE_MM {
        p.at_most(
            K::BridgeSpeed,
            25.0,
            &format!(
                "A slower crossing helps anchor the {:.1} mm bridge.",
                a.bridges.longest_mm
            ),
        );
        if materials.iter().any(|m| brim_by_default(m)) {
            p.at_most(
                K::BridgeFan,
                30.0,
                "Limit bridge cooling to prevent layers from splitting.",
            );
        } else {
            p.at_least(
                K::BridgeFan,
                80.0,
                "Extra cooling helps long spans set before they sag.",
            );
        }
    }
    if a.overhangs.area_mm2 > 0.0 {
        p.set(
            K::OverhangSlowdown,
            true,
            format!(
                "The model leans out up to {:.0}°, and slower overhangs have time to cool.",
                a.overhangs.steepest_deg
            ),
        );
    }
    if a.overhangs.unsupported_area_mm2 > 25.0 && !a.joints.print_in_place && !a.joints.articulated
    {
        let flat = a.flat_undersides.area_mm2 > a.overhangs.unsupported_area_mm2 * 0.5;
        if flat {
            p.set(
                K::SupportStyle,
                "normal",
                "Flat undersides rest better on normal supports than on the tips of a tree.",
            );
        } else {
            p.set(
                K::SupportStyle,
                "organic",
                "Organic trees touch curved overhangs in few places, so they peel off and leave less behind.",
            );
        }
    }
    // Slicers refuse layers of changing height with tree supports.
    let supported = a.overhangs.unsupported_area_mm2 > 25.0
        && !a.joints.print_in_place
        && !a.joints.articulated
        || p.now(K::Supports).is_some_and(|v| v.is_on());
    let trees = match p.picks.get(&K::SupportStyle) {
        Some(pick) => pick.value.choice() != Some("normal"),
        None => job.profiles.trees(),
    };
    if goal == Goal::Quality
        && !(supported && trees)
        && materials.len() == 1
        && a.sloped_top_area_mm2 > 100.0
    {
        p.set(
            K::AdaptiveLayers,
            true,
            "Layers get thinner only where the model slopes, so curves look smooth without slowing the rest.",
        );
    }
    let narrow = a.thin.thinnest_wall_mm.is_some_and(|w| w < nozzle * 3.0);
    if narrow || a.thin.thinnest_pin_mm.is_some() {
        p.set(
            K::WallGenerator,
            "arachne",
            "Variable line widths help the nozzle follow thin walls and pins.",
        );
        p.at_least(
            K::MinLayerTime,
            10.0,
            "Give small layers time to cool before the next pass.",
        );
    }
    if let Some(wall) = a.thin.thinnest_wall_mm.filter(|_| narrow) {
        p.at_most(
            K::OuterWallSpeed,
            60.0,
            &format!("The thinnest wall is {wall} mm, and it wobbles when printed fast."),
        );
    }
    if a.joints.articulated || a.joints.print_in_place {
        let gap = a
            .joints
            .smallest_layer1_gap_mm
            .or(a.joints.tightest_gap_mm)
            .unwrap_or(0.0);
        let tight = gap > 0.0 && gap < 0.4;
        p.at_least(
            K::ElephantFoot,
            if tight { 0.2 } else { 0.15 },
            &format!("Joints {gap} mm apart fuse when the first layer squashes outward."),
        );
        p.at_least(
            K::Infill,
            25.0,
            "Printed joints need solid parts to snap free.",
        );
        if a.joints.articulated {
            let islands = a.joints.bed_islands.max(a.bodies);
            let gap_words = a
                .joints
                .smallest_layer1_gap_mm
                .map(|g| format!("{g} mm"))
                .unwrap_or_else(|| "narrow".into());
            p.set(
                K::BrimType,
                "none",
                format!(
                    "This model has {islands} parts that need to move, so I left the brim off. A brim would fill the {gap_words} gaps and glue them together."
                ),
            );
        }
    } else if let Some(gap) = a.joints.tightest_gap_mm {
        p.at_least(
            K::ElephantFoot,
            0.15,
            &format!("Joints {gap} mm apart fuse when the first layer squashes outward."),
        );
        p.at_least(
            K::Infill,
            25.0,
            "Printed joints need solid parts to snap free.",
        );
    }
}
