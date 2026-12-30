//! What must hold before a job slices, whoever picked its settings. The checks
//! read the finished presets, so a value counts the same from a preset, the AI
//! or the person. Each finding says what is wrong in plain words, and most
//! carry the change that puts it right.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::model_analysis::ModelAnalysis;
use super::profiles::{Capabilities, ResolvedProfiles, SettingKey, SettingValue};
use crate::print_ledger::PastPrints;

/// Where a filament goes when it can't take the CFS.
pub const SIDE_SPOOL: &str = "Side spool";
/// The most TPU a nozzle melts cleanly, in mm³/s.
pub const TPU_MAX_FLOW: f64 = 3.0;
/// PLA and PETG go soft in the extruder above this.
pub const COOL_CHAMBER: f64 = 35.0;
/// Overhangs up to this print without supports.
const SUPPORT_AREA_MM2: f64 = 25.0;
/// Taller than this many times its base, a part gets knocked over.
const TALL: f64 = 5.0;
/// Corners lift on warping materials from this footprint on.
const WIDE_MM: f64 = 80.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rule {
    TpuInCfs,
    /// Filaments of one job that need different heat.
    MixedMaterials,
    TpuCalibration,
    TpuFlow,
    MaterialMismatch,
    NozzleTemp,
    BedTemp,
    ChamberTemp,
    TooBig,
    Supports,
    SupportInterface,
    PrintInPlaceSupports,
    /// Tree supports under layers of changing height, which slicers refuse.
    TreesUnderVariedLayers,
    BedGrip,
    WarpingCorners,
    ColorBleed,
    /// First-layer gaps between moving parts that may fuse.
    Layer1Gaps,
    /// A brim the person kept on an articulated model.
    ArticulatedBrim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// The job doesn't slice like this.
    Block,
    /// It slices, and is likely to fail or look bad.
    Warn,
}

/// The change one click makes.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fix {
    pub label: String,
    /// `None` goes back to the preset.
    pub settings: BTreeMap<SettingKey, Option<SettingValue>>,
    /// Filaments to move to the side spool, from 0.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub side_spool: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    /// The settings it is about.
    pub settings: Vec<SettingKey>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
}

/// What is known of one filament beyond its preset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilamentFacts {
    /// The slot it is mapped to, such as `A1`.
    pub slot: Option<String>,
    /// The material the printer reports in that slot.
    pub loaded: Option<String>,
    /// `#RRGGBB`.
    pub color: Option<String>,
    /// How prints with it turned out.
    pub past: PastPrints,
}

/// Everything the checks look at.
pub struct Job<'a> {
    /// The presets before anything was changed over them.
    pub preset: &'a ResolvedProfiles,
    /// What would slice.
    pub profiles: &'a ResolvedProfiles,
    /// In job order. Missing ones count as unknown.
    pub filaments: &'a [FilamentFacts],
    pub capabilities: &'a Capabilities,
    pub analysis: Option<&'a ModelAnalysis>,
}

/// What a material family takes, in °C.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialLimits {
    pub name: &'static str,
    pub nozzle: (f64, f64),
    pub bed: (f64, f64),
}

const fn limits(name: &'static str, nozzle: (f64, f64), bed: (f64, f64)) -> MaterialLimits {
    MaterialLimits { name, nozzle, bed }
}

/// Longer names first where one starts with another. The ranges hold every
/// preset that ships with the app and the makers' usual advice.
const FAMILIES: [MaterialLimits; 14] = [
    limits("PLA", (180.0, 240.0), (0.0, 70.0)),
    limits("PETG", (215.0, 275.0), (50.0, 95.0)),
    limits("PET", (205.0, 320.0), (50.0, 100.0)),
    limits("ABS", (225.0, 285.0), (70.0, 120.0)),
    limits("ASA", (230.0, 285.0), (70.0, 120.0)),
    limits("TPU", (190.0, 250.0), (0.0, 65.0)),
    limits("PCTG", (235.0, 280.0), (50.0, 90.0)),
    limits("PC", (245.0, 310.0), (80.0, 125.0)),
    limits("PA", (235.0, 320.0), (30.0, 120.0)),
    limits("PPS", (295.0, 350.0), (80.0, 125.0)),
    limits("PP", (215.0, 275.0), (30.0, 100.0)),
    limits("PVA", (185.0, 230.0), (30.0, 70.0)),
    limits("BVOH", (195.0, 230.0), (30.0, 70.0)),
    limits("HIPS", (215.0, 255.0), (70.0, 115.0)),
];

fn family(material: &str) -> Option<&'static MaterialLimits> {
    let upper = material.trim().to_ascii_uppercase();
    if let Some(hit) = FAMILIES.iter().find(|f| upper.starts_with(f.name)) {
        return Some(hit);
    }
    let tokens: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    FAMILIES.iter().find(|f| {
        tokens
            .iter()
            .any(|tok| *tok == f.name || tok.starts_with(f.name))
    })
}

/// Shared material temperature limits for both safety checks and the AI review guard.
pub fn material_family_limits(material: &str) -> Option<MaterialLimits> {
    family(material).copied()
}

/// Whether a material is too soft for a CFS and for the calibration lines.
pub fn is_soft(material: &str) -> bool {
    material.to_ascii_uppercase().contains("TPU")
}

/// The CFS slot a slot name stands for, such as `A1`. A printer with a CFS
/// feeds `Extruder 5` from `B1`.
pub fn cfs_slot(slot: &str, has_cfs: bool) -> Option<String> {
    let slot = slot.trim();
    if let [b'A'..=b'Z' | b'a'..=b'z', b'1'..=b'4'] = slot.as_bytes() {
        return Some(slot.to_ascii_uppercase());
    }
    let number: u8 = slot.strip_prefix("Extruder ")?.trim().parse().ok()?;
    let index = number.checked_sub(1).filter(|n| has_cfs && *n < 26 * 4)?;
    Some(format!("{}{}", char::from(b'A' + index / 4), index % 4 + 1))
}

/// How bright a `#RRGGBB` color looks, from 0 to 1.
fn brightness(color: &str) -> Option<f64> {
    let hex = color.trim().strip_prefix('#')?;
    let part = |n: usize| {
        u8::from_str_radix(hex.get(n..n + 2)?, 16)
            .ok()
            .map(f64::from)
    };
    Some((0.2126 * part(0)? + 0.7152 * part(2)? + 0.0722 * part(4)?) / 255.0)
}

fn fix(label: &str, settings: &[(SettingKey, Option<SettingValue>)]) -> Option<Fix> {
    Some(Fix {
        label: label.into(),
        settings: settings.iter().cloned().collect(),
        side_spool: Vec::new(),
    })
}

/// Hold each soft filament to the flow it can take. A preset may ask for more,
/// and so does a flow meant for the other filaments of the job.
pub fn cap_soft_flow(profiles: &mut ResolvedProfiles) {
    for (n, material) in profiles.materials().iter().enumerate() {
        let flow = profiles.filament_setting(SettingKey::MaxFlow, n);
        let too_fast = flow
            .and_then(|f| f.number())
            .is_none_or(|f| f > TPU_MAX_FLOW);
        if is_soft(material) && too_fast {
            profiles.set_filament(n, SettingKey::MaxFlow, TPU_MAX_FLOW);
        }
    }
}

/// Put right what a vendor's presets get wrong, before anyone changes them.
pub fn correct_presets(profiles: &mut ResolvedProfiles) {
    cap_soft_flow(profiles);
    for (n, material) in profiles.materials().iter().enumerate() {
        let chamber = profiles.filament_setting(SettingKey::ChamberTemp, n);
        let hot = chamber
            .and_then(|c| c.number())
            .is_some_and(|c| c > COOL_CHAMBER);
        if needs_cool_chamber(material) && hot {
            profiles.set_filament(n, SettingKey::ChamberTemp, COOL_CHAMBER);
        }
    }
}

fn needs_cool_chamber(material: &str) -> bool {
    family(material).is_some_and(|f| matches!(f.name, "PLA" | "PETG"))
}

/// Shared check for materials that soften/clog in a heated chamber (> COOL_CHAMBER °C).
pub fn material_needs_cool_chamber(material: &str) -> bool {
    needs_cool_chamber(material)
}

/// Why a job can't slice, when something has to change first.
pub fn refuse(found: &[Finding]) -> Result<(), String> {
    let reasons: Vec<&str> = found
        .iter()
        .filter(|f| f.severity == Severity::Block)
        .map(|f| f.message.as_str())
        .collect();
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons.join(" "))
    }
}

impl Job<'_> {
    /// Everything wrong with the job, the ones that stop it first.
    pub fn check(&self) -> Vec<Finding> {
        let mut found = Vec::new();
        let presets = self.profiles.materials();
        for (n, preset) in presets.iter().enumerate() {
            let facts = self.filaments.get(n).cloned().unwrap_or_default();
            self.check_filament(n, preset, &facts, &mut found);
        }
        self.check_together(&presets, &mut found);
        self.check_calibration(&presets, &mut found);
        self.check_layers(&mut found);
        if let Some(analysis) = self.analysis {
            self.check_shape(analysis, &presets, &mut found);
        }
        self.check_colors(&mut found);
        // One setting covers every filament, so say each thing once.
        let mut seen = BTreeSet::new();
        found.retain(|f| seen.insert((f.rule, f.message.clone())));
        found.sort_by_key(|f| f.severity == Severity::Warn);
        found
    }

    fn number(&self, key: SettingKey, filament: usize) -> Option<f64> {
        self.profiles.filament_setting(key, filament)?.number()
    }

    fn check_filament(
        &self,
        n: usize,
        preset: &str,
        facts: &FilamentFacts,
        found: &mut Vec<Finding>,
    ) {
        let loaded = facts.loaded.as_deref().unwrap_or(preset);
        let slot = facts.slot.as_deref().unwrap_or_default();
        let in_cfs = cfs_slot(slot, self.capabilities.has_cfs);
        let slot = in_cfs.as_deref().unwrap_or(slot);
        if (is_soft(preset) || is_soft(loaded)) && in_cfs.is_some() {
            found.push(Finding {
                rule: Rule::TpuInCfs,
                severity: Severity::Block,
                settings: Vec::new(),
                message: format!(
                    "TPU is mapped to CFS slot {slot}. It is too soft for the CFS and jams there, so it has to feed from the side spool."
                ),
                fix: Some(Fix {
                    label: "Use the side spool".into(),
                    side_spool: vec![n],
                    ..Fix::default()
                }),
            });
        }
        let known = |material: &str| family(material).map(|f| f.name);
        if known(loaded).is_some() && known(preset).is_some() && known(loaded) != known(preset) {
            found.push(Finding {
                rule: Rule::MaterialMismatch,
                severity: Severity::Block,
                settings: Vec::new(),
                message: format!(
                    "Filament {} is set up for {preset}, and slot {slot} holds {loaded}. Pick a {loaded} filament or another slot.",
                    n + 1
                ),
                fix: None,
            });
        }
        if is_soft(preset) {
            if let Some(flow) = self
                .number(SettingKey::MaxFlow, n)
                .filter(|f| *f > TPU_MAX_FLOW)
            {
                found.push(Finding {
                    rule: Rule::TpuFlow,
                    severity: Severity::Block,
                    settings: vec![SettingKey::MaxFlow],
                    message: format!(
                        "A flow of {flow} mm³/s is too fast for TPU, which buckles in the extruder above {TPU_MAX_FLOW} mm³/s."
                    ),
                    fix: fix(
                        &format!("Set {TPU_MAX_FLOW} mm³/s"),
                        &[(SettingKey::MaxFlow, Some(TPU_MAX_FLOW.into()))],
                    ),
                });
            }
        }
        let hot = self
            .number(SettingKey::ChamberTemp, n)
            .filter(|c| *c > COOL_CHAMBER);
        if let Some(chamber) = hot.filter(|_| needs_cool_chamber(preset)) {
            found.push(Finding {
                rule: Rule::ChamberTemp,
                severity: Severity::Block,
                settings: vec![SettingKey::ChamberTemp],
                message: format!(
                    "A {chamber} °C chamber is too warm for {preset}. It goes soft in the extruder and clogs above {COOL_CHAMBER} °C."
                ),
                fix: fix(
                    &format!("Set {COOL_CHAMBER} °C"),
                    &[(SettingKey::ChamberTemp, Some(COOL_CHAMBER.into()))],
                ),
            });
        }
        let limits = family(loaded);
        let own = self
            .profiles
            .nozzle_range(n)
            .filter(|_| known(loaded) == known(preset));
        let nozzle = match (limits.map(|l| l.nozzle), own) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            (range, own) => range.or(own),
        };
        for (key, rule, what, range) in [
            (SettingKey::NozzleTemp, Rule::NozzleTemp, "nozzle", nozzle),
            (
                SettingKey::BedTemp,
                Rule::BedTemp,
                "bed",
                limits.map(|l| l.bed),
            ),
        ] {
            let (Some(temp), Some((low, high))) = (self.number(key, n), range) else {
                continue;
            };
            // A preset knows its own filament better than its family does.
            let own = known(loaded) == known(preset)
                && self.preset.filament_setting(key, n) == Some(temp.into());
            if own || (low..=high).contains(&temp) {
                continue;
            }
            let side = if temp > high { "hot" } else { "cold" };
            found.push(Finding {
                rule,
                severity: Severity::Block,
                settings: vec![key],
                message: format!(
                    "A {temp} °C {what} is too {side} for {loaded}, which prints from {low} to {high} °C."
                ),
                fix: fix("Use the filament's own temperature", &[(key, None)]),
            });
        }
    }

    /// Filaments on one bed, in one chamber, have to stand the same heat.
    fn check_together(&self, presets: &[String], found: &mut Vec<Finding>) {
        let mut block = |message: String| {
            found.push(Finding {
                rule: Rule::MixedMaterials,
                severity: Severity::Block,
                settings: Vec::new(),
                message,
                fix: None,
            });
        };
        let known: Vec<(usize, &MaterialLimits)> = presets
            .iter()
            .enumerate()
            .filter_map(|(n, m)| Some((n, family(m)?)))
            .collect();
        for (n, cool) in &known {
            for (m, warm) in &known {
                let chamber = self
                    .number(SettingKey::ChamberTemp, *m)
                    .filter(|c| self.capabilities.has_chamber_temp && *c > COOL_CHAMBER);
                if cool.bed.1 <= warm.bed.0 {
                    block(format!(
                        "{} and {} can't share a bed. {} needs it at {} °C or more and {} takes {} °C at most. Print them as separate jobs.",
                        cool.name, warm.name, warm.name, warm.bed.0, cool.name, cool.bed.1
                    ));
                } else if let Some(chamber) = chamber.filter(|_| {
                    needs_cool_chamber(cool.name) && !needs_cool_chamber(warm.name) && n != m
                }) {
                    block(format!(
                        "{} warms the chamber to {chamber} °C, and {} clogs above {COOL_CHAMBER} °C. Print them as separate jobs.",
                        warm.name, cool.name
                    ));
                }
            }
        }
    }

    fn check_calibration(&self, presets: &[String], found: &mut Vec<Finding>) {
        let on = self
            .profiles
            .setting(SettingKey::Calibration)
            .is_some_and(|v| v.is_on());
        if on && presets.iter().any(|m| is_soft(m)) {
            found.push(Finding {
                rule: Rule::TpuCalibration,
                severity: Severity::Block,
                settings: vec![SettingKey::Calibration],
                message: "Calibration is on for a TPU print. The soft filament smears the calibration lines, so pressure advance and flow come out wrong.".into(),
                fix: fix("Turn calibration off", &[(SettingKey::Calibration, Some(false.into()))]),
            });
        }
    }

    fn check_shape(&self, a: &ModelAnalysis, presets: &[String], found: &mut Vec<Finding>) {
        let mut warn = |rule, settings: &[SettingKey], message: String, fix| {
            found.push(Finding {
                rule,
                severity: Severity::Warn,
                settings: settings.to_vec(),
                message,
                fix,
            });
        };
        if let (Some(false), Some([x, y, z])) = (a.fits_bed, self.capabilities.bed_size_mm) {
            let [w, d, h] = a.size_mm;
            warn(
                Rule::TooBig,
                &[],
                format!("The model is {w} × {d} × {h} mm and the printer builds {x} × {y} × {z} mm. Scale it down, turn it or split it."),
                None,
            );
        }
        let on = |key| self.profiles.setting(key).is_some_and(|v| v.is_on());
        let supported = on(SettingKey::Supports);
        let area = a.overhangs.unsupported_area_mm2;
        let flat = a.flat_undersides.area_mm2 > SUPPORT_AREA_MM2;
        let dense = [
            (SettingKey::SupportInterfaceLayers, Some(3.0.into())),
            (SettingKey::SupportInterfaceSpacing, Some(0.2.into())),
        ];
        if area > SUPPORT_AREA_MM2 && !supported {
            let message = format!(
                "{area:.0} mm² of the model hangs in the air at up to {:.0}°, with nothing under it.",
                a.overhangs.steepest_deg
            );
            if a.joints.print_in_place {
                warn(
                    Rule::PrintInPlaceSupports,
                    &[SettingKey::Supports],
                    format!("{message} Supports could fuse its joints, so turn the model first if you can."),
                    None,
                );
            } else {
                let mut settings = vec![(SettingKey::Supports, Some(true.into()))];
                if flat {
                    settings.extend(dense.clone());
                }
                warn(
                    Rule::Supports,
                    &[SettingKey::Supports],
                    message,
                    fix("Add easy-peel supports", &settings),
                );
            }
        }
        let layers = self
            .number(SettingKey::SupportInterfaceLayers, 0)
            .unwrap_or(0.0);
        if supported && flat && layers < 3.0 {
            warn(
                Rule::SupportInterface,
                &[SettingKey::SupportInterfaceLayers],
                format!(
                    "{:.0} mm² of flat underside rests on supports. With fewer than 3 dense layers between them it sags and looks rough.",
                    a.flat_undersides.area_mm2
                ),
                fix("Use 3 dense layers", &dense),
            );
        }
        let brim = self.profiles.setting(SettingKey::BrimType);
        let brim_on = brim.as_ref().and_then(|b| b.choice()) != Some("none");
        if a.joints.articulated {
            if let Some(gap) = a.joints.smallest_layer1_gap_mm {
                let nozzle = self.profiles.nozzle();
                let line = self.profiles.first_layer_line_width();
                if gap < super::model_analysis::layer1_expand_fuse_mm(line, nozzle) {
                    let foot = self
                        .profiles
                        .setting(SettingKey::ElephantFoot)
                        .and_then(|value| value.number())
                        .unwrap_or(0.0);
                    let raise = foot < 0.2;
                    let message = if raise {
                        format!(
                            "The smallest first-layer gap is {gap} mm. The first-layer line width is {line} mm. Grown by half that width, the moving parts may fuse. Elephant-foot compensation of 0.2 mm can help, and extra elephant-foot layers are optional. Review the change before applying it."
                        )
                    } else {
                        format!(
                            "The smallest first-layer gap is {gap} mm. The first-layer line width is {line} mm. Grown by half that width, the moving parts may fuse. Elephant-foot compensation is already {foot} mm."
                        )
                    };
                    warn(
                        Rule::Layer1Gaps,
                        &[SettingKey::ElephantFoot],
                        message,
                        raise
                            .then(|| {
                                fix(
                                    "Set elephant-foot compensation to 0.2 mm",
                                    &[(SettingKey::ElephantFoot, Some(0.2.into()))],
                                )
                            })
                            .flatten(),
                    );
                }
            }
            if brim_on {
                warn(
                    Rule::ArticulatedBrim,
                    &[SettingKey::BrimType],
                    "A brim can fuse the moving parts of this model. The gaps stay open without it.".into(),
                    None,
                );
            }
            // Combined contact holds the print; a brim around each island would
            // fill the gaps, so the bed-grip brim fix stays off.
            return;
        }
        if brim_on {
            return;
        }
        let s = &a.stance;
        let small =
            s.smallest_contact_mm2 < 25.0 || (s.smallest_contact_mm2 < 100.0 && s.height_mm > 15.0);
        if s.height_to_base >= TALL || (small && s.height_mm > 2.0) {
            warn(
                Rule::BedGrip,
                &[SettingKey::BrimType],
                format!(
                    "The model is {} mm tall on a base {} mm wide with {} mm² on the bed, so it can come loose.",
                    s.height_mm, s.base_width_mm, s.smallest_contact_mm2
                ),
                fix("Add an outer brim", &[(SettingKey::BrimType, Some("outer".into()))]),
            );
        } else if s.longest_side_mm >= WIDE_MM
            && presets.iter().any(|m| super::profiles::brim_by_default(m))
        {
            warn(
                Rule::WarpingCorners,
                &[SettingKey::BrimType],
                format!(
                    "The corners of a {} mm footprint lift in {}.",
                    s.longest_side_mm,
                    presets.join(" and ")
                ),
                fix(
                    "Add mouse ears",
                    &[(SettingKey::BrimType, Some("ears".into()))],
                ),
            );
        }
    }

    fn check_layers(&self, found: &mut Vec<Finding>) {
        let on = |key| self.profiles.setting(key).is_some_and(|v| v.is_on());
        if on(SettingKey::AdaptiveLayers) && on(SettingKey::Supports) && self.profiles.trees() {
            found.push(Finding {
                rule: Rule::TreesUnderVariedLayers,
                severity: Severity::Block,
                settings: vec![SettingKey::AdaptiveLayers, SettingKey::SupportStyle],
                message: "Tree supports need layers of one height, so the slicer refuses them with variable layer height. Keep the layers even, or use normal supports.".into(),
                fix: fix(
                    "Keep the layers even",
                    &[(SettingKey::AdaptiveLayers, Some(false.into()))],
                ),
            });
        }
    }

    fn check_colors(&self, found: &mut Vec<Finding>) {
        let flushes = self
            .profiles
            .setting(SettingKey::FlushIntoInfill)
            .is_some_and(|v| v.is_on());
        if flushes && self.mixes_light_and_dark() {
            found.push(Finding {
                rule: Rule::ColorBleed,
                severity: Severity::Warn,
                settings: vec![SettingKey::FlushIntoInfill],
                message: "Color changes flush into the infill, and the dark filament shows through the light one's walls.".into(),
                fix: fix(
                    "Stop flushing into infill",
                    &[(SettingKey::FlushIntoInfill, Some(false.into()))],
                ),
            });
        }
    }

    /// Whether a dark filament could show through a light one.
    pub fn mixes_light_and_dark(&self) -> bool {
        let shades: Vec<f64> = (0..self.profiles.filament_count())
            .filter_map(|n| {
                let own = self.filaments.get(n).and_then(|f| f.color.as_deref());
                brightness(own.or_else(|| self.profiles.preset_color(n))?)
            })
            .collect();
        let light = shades.iter().copied().fold(0.0, f64::max);
        let dark = shades.iter().copied().fold(1.0, f64::min);
        light > 0.6 && light - dark > 0.35
    }
}

#[cfg(test)]
#[path = "safety_tests.rs"]
mod tests;
