//! Settings for a goal, worked out from the model's shape, the filaments and
//! the printer. Each pick says why in plain words.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model_analysis::BRIDGE_MM;
use super::profiles::{brim_by_default, SettingKey, SettingValue};
use super::safety::{abrasive_by_name, family_name, is_soft, needs_hardened_nozzle, Job};

/// What the person wants most from the print.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
    #[default]
    Balanced,
    Quality,
    Speed,
    Strength,
    Articulated,
}

/// One value the AI chose, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    pub value: SettingValue,
    pub why: String,
}

pub type Picks = BTreeMap<SettingKey, Pick>;

/// Picks together with learned notes and diagnostics for skipped out-of-range values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recommendation {
    pub picks: Picks,
    pub learned_notes: Vec<String>,
    pub adjusted: Vec<String>,
}

/// Picks that differ from what the presets already say.
pub(super) struct Picker<'a> {
    pub(super) job: &'a Job<'a>,
    pub(super) picks: Picks,
    pub(super) learned_notes: Vec<String>,
    pub(super) adjusted: Vec<String>,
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
        if let Err(reason) = self.job.profiles.check_setting(key, &value) {
            let note = format!("Skipped {} ({}): {reason}", key.label(), key.show(&value));
            if !self.adjusted.contains(&note) {
                self.adjusted.push(note);
            }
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

    pub(super) fn at_most(&mut self, key: SettingKey, most: f64, why: &str) {
        if self.picked_number(key).is_none_or(|now| now > most) {
            self.set(key, most, why);
        }
    }

    pub(super) fn note_learned(&mut self, note: String) {
        if !self.learned_notes.contains(&note) {
            self.learned_notes.push(note);
        }
    }

    pub(super) fn note_adjusted(&mut self, note: String) {
        if !self.adjusted.contains(&note) {
            self.adjusted.push(note);
        }
    }
}

/// A share of the nozzle, in whole hundredths of a millimetre.
fn of_nozzle(nozzle: f64, share: f64) -> f64 {
    (nozzle * share * 100.0).round() / 100.0
}

/// The settings for a goal, with what past prints taught and any diagnostics.
pub(super) fn recommend_with_notes(goal: Goal, job: &Job<'_>) -> Recommendation {
    let mut p = Picker {
        job,
        picks: Picks::new(),
        learned_notes: Vec::new(),
        adjusted: Vec::new(),
    };
    pick_for(goal, &mut p);
    p.learn();
    Recommendation {
        picks: p.picks,
        learned_notes: p.learned_notes,
        adjusted: p.adjusted,
    }
}

/// The settings for a goal, with what past prints taught. What a safety check
/// would add, such as supports and a brim, comes from [`Job::check`] and not
/// from here.
pub fn recommend(goal: Goal, job: &Job<'_>) -> Picks {
    recommend_with_notes(goal, job).picks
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
            let speed_layer = of_nozzle(nozzle, 0.6);
            let cap = layer_height_cap(p, nozzle);
            p.at_least(
                K::LayerHeight,
                speed_layer.min(cap),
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
        Goal::Articulated => {
            p.at_most(
                K::OuterWallSpeed,
                80.0,
                "Slower outer walls keep moving joint clearances clean.",
            );
            p.set(
                K::Seam,
                "aligned",
                "An aligned seam keeps bumps out of moving joint clearances.",
            );
            p.at_least(
                K::Infill,
                30.0,
                "Articulated joints need solid walls and infill to snap free cleanly.",
            );
            p.set(
                K::InfillPattern,
                "gyroid",
                "Gyroid is equally strong in every direction.",
            );
            p.set(
                K::Supports,
                false,
                "Supports inside moving joints can lock them together.",
            );
            p.set(
                K::BrimType,
                "none",
                "Leaving the brim off keeps moving joint clearances open.",
            );
            p.at_least(
                K::ElephantFoot,
                0.15,
                "Elephant-foot compensation keeps first-layer joint gaps from fusing.",
            );
        }
    }
    if soft
        || materials
            .iter()
            .any(|m| m.to_ascii_uppercase().contains("PETG"))
    {
        p.set(
            K::ReduceCrossingWall,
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
        // Keep the stricter ABS/ASA-style cap from #3556, then material bands may lower further.
        p.at_most(
            K::PartFan,
            30.0,
            "ABS, ASA, PC, PA/Nylon, and PP split between layers when they cool too fast.",
        );
    }
    material_rules(p, soft);
    // Auto-Tune never exceeds 70% of the nozzle (or the printer's own max).
    let cap = layer_height_cap(p, nozzle);
    p.at_most(
        K::LayerHeight,
        cap,
        &format!("Layer height stays at most {cap} mm (70% of the {nozzle} mm nozzle)."),
    );
    let Some(a) = job.analysis else {
        return;
    };
    if close_fit {
        p.set(
            K::SupportOnBuildPlateOnly,
            true,
            "Starting supports on the plate keeps them out of moving joints.",
        );
        if !a.joints.print_in_place
            && p.now(K::WallOrder)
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
    if let Some(pin) = a
        .thin
        .thinnest_pin_mm
        .filter(|pin| *pin < nozzle * 4.0 - 1e-9)
    {
        p.at_most(
            K::OuterWallSpeed,
            40.0,
            &format!("The thinnest pin is {pin} mm, so a slower outer wall keeps it from melting into a blob."),
        );
        p.at_least(
            K::MinLayerTime,
            8.0,
            &format!("Tiny pins need extra cooling time; the thinnest is {pin} mm."),
        );
        p.set(
            K::OverhangSlowdown,
            true,
            format!("Cooling slowdown helps the {pin} mm pin solidify before the next layer."),
        );
    }
    if a.bridges.longest_mm > BRIDGE_MM {
        let span = a.bridges.longest_mm;
        p.set(
            K::OverhangSlowdown,
            true,
            format!("A {span} mm bridge needs overhang slowdown so the span does not sag."),
        );
        // Orca/Creality floor is 1 mm/s; keep Auto-Tune above that shared floor.
        p.at_most(
            K::BridgeSpeed,
            25.0,
            &format!("A {span} mm bridge prints cleaner when bridge speed stays moderate."),
        );
        if p.picked_number(K::BridgeSpeed).is_some_and(|s| s < 1.0)
            || p.number(K::BridgeSpeed).is_some_and(|s| s < 1.0)
        {
            p.at_least(
                K::BridgeSpeed,
                1.0,
                "Bridge speed stays at least 1 mm/s on Orca and Creality-format profiles.",
            );
        }
        let fan = fan_cap_for_materials(p, &materials).unwrap_or(100.0);
        p.at_least(
            K::BridgeFan,
            fan.min(100.0),
            &format!(
                "Bridge cooling uses the overhang fan so the {span} mm span sets before it sags."
            ),
        );
        if materials
            .iter()
            .any(|m| matches!(family_name(m), Some("PLA" | "PETG")) || abrasive_by_name(m))
        {
            // Internal bridge fan is Orca 2.3+ only; check_setting / engine_keys skip when unsupported.
            p.set(
                K::InternalBridgeFan,
                fan.min(100.0),
                format!(
                    "Internal bridges on a {span} mm span get the same cooling as the outer ones."
                ),
            );
        }
    }
    // PLA overhang cooling, capped by the active profile maximum.
    if materials.iter().any(|m| family_name(m) == Some("PLA"))
        && (a.overhangs.steepest_deg > 50.0 || a.bridges.longest_mm > BRIDGE_MM)
    {
        let cap = fan_cap_for_materials(p, &materials).unwrap_or(100.0);
        let target = 80.0_f64.min(cap);
        p.at_least(
            K::PartFan,
            target,
            &format!(
                "PLA overhangs and bridges need part cooling; the fan stays at most {cap}% from the profile."
            ),
        );
    }
    if a.joints.articulated || a.joints.print_in_place {
        let gap = a
            .joints
            .smallest_layer1_gap_mm
            .or(a.joints.tightest_gap_mm)
            .unwrap_or(0.0);
        let tight = gap > 0.0 && gap < 0.4;
        if !p.job.profiles.has_raft() {
            p.at_least(
                K::ElephantFoot,
                if tight { 0.2 } else { 0.15 },
                &format!("Joints {gap} mm apart fuse when the first layer squashes outward."),
            );
        }
        p.at_least(
            K::Infill,
            25.0,
            "Printed joints need solid parts to snap free.",
        );
        if a.joints.print_in_place {
            print_in_place_rules(p, goal, nozzle, a.overhangs.steepest_deg, gap);
        }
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
        if !p.job.profiles.has_raft() {
            p.at_least(
                K::ElephantFoot,
                0.15,
                &format!("Joints {gap} mm apart fuse when the first layer squashes outward."),
            );
        }
        p.at_least(
            K::Infill,
            25.0,
            "Printed joints need solid parts to snap free.",
        );
    }
}

/// Layer height ceiling: 70% of the nozzle, or the printer profile max if lower.
fn layer_height_cap(p: &Picker<'_>, nozzle: f64) -> f64 {
    let share = of_nozzle(nozzle, 0.7);
    p.job
        .profiles
        .max_layer_height()
        .map(|m| m.min(share))
        .unwrap_or(share)
}

/// Fallback profile-spread fan caps by material family (Researchy 2026-12-29).
fn material_fan_band(material: &str) -> Option<(f64, f64)> {
    let family = family_name(material)?;
    let abrasive = abrasive_by_name(material);
    let (low, high) = match (family, abrasive) {
        ("PETG", true) => (0.0, 90.0),
        ("PETG", false) => (0.0, 90.0),
        ("ABS" | "ASA", _) => (0.0, 80.0),
        ("TPU", _) => (0.0, 100.0),
        ("PLA", true) => (0.0, 100.0),
        ("PA", true) => (0.0, 80.0),
        ("PA", false) => (0.0, 90.0),
        ("PC", _) => (0.0, 60.0),
        ("PP", _) => (0.0, 100.0),
        _ => return None,
    };
    Some((low, high))
}

pub(super) fn fan_cap_for_materials(p: &Picker<'_>, materials: &[String]) -> Option<f64> {
    let mut cap = f64::INFINITY;
    for (n, material) in materials.iter().enumerate() {
        let band = material_fan_band(material).map(|(_, high)| high);
        let profile = p
            .job
            .preset
            .part_fan_max(n)
            .or_else(|| p.job.profiles.part_fan_max(n));
        let material_cap = match (band, profile) {
            (Some(band), Some(profile)) => band.min(profile),
            (Some(band), None) => band,
            (None, Some(profile)) => profile,
            (None, None) => continue,
        };
        cap = cap.min(material_cap);
    }
    cap.is_finite().then_some(cap)
}

fn material_rules(p: &mut Picker<'_>, soft: bool) {
    use SettingKey as K;
    let materials = p.job.profiles.materials();
    let nozzle = p.job.profiles.nozzle();
    for (n, material) in materials.iter().enumerate() {
        let hrc = p.job.profiles.filament_raw_number(n, "required_nozzle_HRC");
        let abrasive_flag = p.job.profiles.filament_raw_bool(n, "filament_abrasive");
        if needs_hardened_nozzle(material, hrc, abrasive_flag) {
            p.at_least(
                K::Walls,
                3.0,
                &format!("{material} is abrasive; three or more walls keep the surface dense."),
            );
            if nozzle < 0.4 - 1e-9 {
                // Blocking happens in safety; Auto-Tune still records the wall pick.
                let _ = nozzle;
            } else {
                let note = format!(
                    "{material} wears a soft nozzle; use a hardened nozzle if this printer does not already have one."
                );
                if !p.adjusted.iter().any(|n| n.contains("hardened nozzle")) {
                    p.adjusted.push(note);
                }
            }
        }
        if family_name(material) == Some("PETG") {
            p.set(
                K::Wipe,
                true,
                "PETG strings easily; wiping the nozzle before a travel move breaks the string.",
            );
        }
        if let Some((_, band_high)) = material_fan_band(material) {
            let profile_max = p.job.profiles.part_fan_max(n);
            let cap = profile_max.map(|m| m.min(band_high)).unwrap_or(band_high);
            // Never raise fan above the profile max / band; only lower when above.
            p.at_most(
                K::PartFan,
                cap,
                &format!(
                    "{material} keeps part cooling at most {cap}% (profile and material band)."
                ),
            );
            if p.job.capabilities.has_aux_fan {
                if let Some(aux) = p.picked_number(K::AuxFan).or_else(|| p.number(K::AuxFan)) {
                    if aux > cap {
                        p.at_most(
                            K::AuxFan,
                            cap,
                            &format!("The auxiliary fan follows the same {cap}% ceiling as the part fan."),
                        );
                    }
                }
            }
        }
        // Chamber: only with chamber control; suggest up to 60 °C for large warp-prone parts.
        if p.job.capabilities.has_chamber_temp {
            let family = family_name(material);
            if matches!(family, Some("ABS" | "ASA" | "PC" | "PA")) {
                let large = p
                    .job
                    .analysis
                    .is_some_and(|a| a.size_mm.iter().copied().fold(0.0, f64::max) >= 80.0);
                if large {
                    let profile = p
                        .job
                        .profiles
                        .chamber_temp_raw(n)
                        .or_else(|| p.number(K::ChamberTemp));
                    let printer_max = 60.0;
                    let target = profile
                        .map(|t| t.max(50.0).min(printer_max))
                        .unwrap_or(60.0)
                        .min(printer_max);
                    if profile.is_none_or(|t| t + 1e-9 < target) {
                        p.at_least(
                            K::ChamberTemp,
                            target,
                            &format!(
                                "A large {material} part holds size better with a warm chamber (at most {printer_max} °C)."
                            ),
                        );
                    }
                }
            }
        }
    }
    if soft {
        // Soft filaments: keep printer retraction unless the filament already overrides;
        // nudge into the direct-drive soft band when the preset is far outside it.
        let own = p.number(K::Retraction);
        let printer = p.job.profiles.printer_retraction();
        let now = own.or(printer);
        if let Some(mm) = now.filter(|mm| *mm < 1.5 || *mm > 3.0) {
            // Only adjust when there is no explicit filament override near the soft band.
            if own.is_none() || own.is_some_and(|v| (v - mm).abs() < 1e-9) {
                p.set(
                    K::Retraction,
                    2.2,
                    "Soft filaments need about 2.0–2.5 mm of retraction on a direct drive.",
                );
            }
        }
    }
}

fn print_in_place_rules(p: &mut Picker<'_>, goal: Goal, nozzle: f64, steepest_deg: f64, gap: f64) {
    use SettingKey as K;
    let pip_cap = of_nozzle(nozzle, 0.5).min(layer_height_cap(p, nozzle));
    p.at_most(
        K::LayerHeight,
        pip_cap,
        &format!(
            "Print-in-place joints stay accurate when layers are at most {pip_cap} mm (50% of the {nozzle} mm nozzle), even for a fast print."
        ),
    );
    // Speed may have raised layer height; the print-in-place cap wins.
    let _ = goal;
    let walls = p
        .picked_number(K::Walls)
        .or_else(|| p.number(K::Walls))
        .unwrap_or(2.0);
    let large_overhang = steepest_deg > 50.0;
    if walls >= 3.0 - 1e-9 && !large_overhang {
        p.set(
            K::WallOrder,
            "innerOuterInner",
            "Inner-outer-inner walls keep print-in-place clearances true to size when there are three or more walls.",
        );
    } else {
        p.set(
            K::WallOrder,
            "innerOuter",
            "Inner then outer walls, with a precise outer wall, keep tight clearances accurate.",
        );
        p.set(
            K::PreciseOuterWall,
            true,
            "Precise outer wall keeps the measured clearance on print-in-place joints.",
        );
    }
    // Never invent XY compensation; reuse a measured/non-zero preset value only.
    for key in [K::XyContour, K::XyHole] {
        let measured = p.number(key).filter(|v| v.abs() > 1e-9);
        if let Some(value) = measured {
            p.set(
                key,
                value,
                "Keeping the measured XY compensation from calibration for this printer, nozzle and filament.",
            );
        }
    }
    // Never add brim/ears to print-in-place.
    p.set(
        K::BrimType,
        "none",
        "A brim would fill print-in-place gaps and fuse the moving parts.",
    );
    if gap > 0.0 && gap < 0.30 - 1e-9 {
        let note = format!(
            "Print-in-place gap is {gap} mm (under 0.30 mm). Moving parts may fuse; check clearances after printing."
        );
        if !p.adjusted.contains(&note) {
            p.adjusted.push(note);
        }
    }
}

#[cfg(test)]
#[path = "recommend_tests.rs"]
mod recommend_tests;
