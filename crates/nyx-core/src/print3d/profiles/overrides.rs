//! Settings chosen over the presets for one slice, by the person or the AI. A
//! setting left out keeps what the process and its tuning say.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::settings::{SettingKind, SettingValue, Target};
use super::{Profile, ResolvedProfiles, SettingKey};
use crate::creality::SelfTest;

/// The chosen settings, checked when they are applied. In JSON it is one flat
/// object, `{"layerHeight": 0.16, "walls": 3}`, and `null` leaves one out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "BTreeMap<SettingKey, Option<SettingValue>>")]
pub struct Overrides(pub BTreeMap<SettingKey, SettingValue>);

impl From<BTreeMap<SettingKey, Option<SettingValue>>> for Overrides {
    fn from(all: BTreeMap<SettingKey, Option<SettingValue>>) -> Self {
        all.into_iter()
            .filter_map(|(key, value)| Some((key, value?)))
            .collect()
    }
}

impl FromIterator<(SettingKey, SettingValue)> for Overrides {
    fn from_iter<I: IntoIterator<Item = (SettingKey, SettingValue)>>(all: I) -> Self {
        Self(all.into_iter().collect())
    }
}

/// The bed temperature of each kind of plate, `0` where it can't be used.
const PLATES: [&str; 5] = ["hot", "textured", "cool", "eng", "textured_cool"];

/// Write a value the way the preset has it: a list stays a list.
fn put(profile: &mut Profile, key: &str, value: impl Into<String>) {
    let value = value.into();
    let value = match profile.get(key) {
        Some(Value::Array(list)) => json!(vec![value; list.len().max(1)]),
        _ => json!(value),
    };
    profile.insert(key.into(), value);
}

/// Filament settings are lists with one value per nozzle.
fn put_filament(profile: &mut Profile, key: &str, value: impl Into<String>) {
    let old = profile
        .get(key)
        .and_then(Value::as_array)
        .map_or(1, Vec::len);
    profile.insert(key.into(), json!(vec![value.into(); old.max(1)]));
}

/// The first value of a setting, whether the preset has a list or a string.
fn first<'a>(profile: &'a Profile, key: &str) -> Option<&'a str> {
    match profile.get(key)? {
        Value::Array(list) => list.first()?.as_str(),
        value => value.as_str(),
    }
    .filter(|v| !v.is_empty() && *v != "nil")
}

fn first_number(profile: &Profile, key: &str) -> Option<f64> {
    let text = first(profile, key)?.trim().trim_end_matches('%');
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

fn flag(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

impl ResolvedProfiles {
    /// Millimetres.
    pub fn nozzle(&self) -> f64 {
        first_number(&self.machine, "nozzle_diameter")
            .filter(|d| *d > 0.0)
            .unwrap_or(0.4)
    }

    /// The thinnest layer to vary a layer height down to.
    pub(crate) fn thinnest_layer(&self, layer: f64) -> f64 {
        let printer = first_number(&self.machine, "min_layer_height").unwrap_or(0.08);
        printer.max(layer * 0.5).min(layer)
    }

    /// Check one chosen value for this printer.
    pub fn check_setting(&self, key: SettingKey, value: &SettingValue) -> Result<(), String> {
        key.check(value, self.nozzle())?;
        match (key, value) {
            (SettingKey::ChamberTemp, SettingValue::Number(t))
                if *t > 0.0
                    && first(&self.machine, "support_chamber_temp_control") != Some("1") =>
            {
                Err("This printer doesn't control its chamber temperature.".into())
            }
            (SettingKey::AuxFan, SettingValue::Number(speed))
                if *speed > 0.0 && first(&self.machine, "auxiliary_fan") != Some("1") =>
            {
                Err("This printer has no auxiliary fan.".into())
            }
            (SettingKey::AdaptiveLayers, SettingValue::Toggle(true))
                if self.filaments.len() > 1 =>
            {
                // The prime tower needs the same layers all over the plate.
                Err("Variable layer height works with one filament.".into())
            }
            (SettingKey::ColorChanges, SettingValue::Bands(bands)) => {
                let count = self.filaments.len();
                match bands.iter().find(|b| b.filament == 0 || b.filament > count) {
                    Some(b) => Err(format!(
                        "The color change at {} mm uses filament {}, and the job has {count}.",
                        b.z, b.filament
                    )),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    /// Apply the chosen settings over the tuned process. One bad value leaves
    /// everything as it was.
    pub fn override_settings(&mut self, chosen: &Overrides) -> Result<(), String> {
        for (key, value) in &chosen.0 {
            self.check_setting(*key, value)?;
        }
        let supported = first(&self.process, "enable_support") == Some("1");
        for (key, value) in &chosen.0 {
            self.apply(*key, value);
        }
        let turned_on = !supported && first(&self.process, "enable_support") == Some("1");
        if turned_on {
            self.easy_supports(|key| chosen.0.contains_key(&key));
        } else if supported
            && chosen.0.contains_key(&SettingKey::LayerHeight)
            && !chosen.0.contains_key(&SettingKey::SupportGap)
        {
            self.easy_gap();
        }
        Ok(())
    }

    fn easy_gap(&mut self) {
        if let Some(layer) = first_number(&self.process, "layer_height").filter(|h| *h > 0.0) {
            let gap = super::tuning::release_gap(layer).to_string();
            put(&mut self.process, "support_top_z_distance", gap);
        }
    }

    /// Space supports to come off by hand, except where a value was `chosen`.
    pub(super) fn easy_supports(&mut self, chosen: impl Fn(SettingKey) -> bool) {
        if !chosen(SettingKey::SupportGap) {
            self.easy_gap();
        }
        put(&mut self.process, "support_object_xy_distance", "0.4");
        if !chosen(SettingKey::SupportInterfaceLayers) {
            put(&mut self.process, "support_interface_top_layers", "2");
        }
        if !chosen(SettingKey::SupportInterfaceSpacing) {
            put(&mut self.process, "support_interface_spacing", "0.5");
        }
    }

    fn apply(&mut self, key: SettingKey, value: &SettingValue) {
        let spec = key.spec();
        let text = match (spec.kind, value) {
            (_, SettingValue::Toggle(on)) => flag(*on).to_string(),
            (_, SettingValue::Number(n)) if key == SettingKey::Infill => format!("{n}%"),
            (_, SettingValue::Number(n)) => n.to_string(),
            (SettingKind::Choice(choices), SettingValue::Choice(name)) => choices
                .iter()
                .find(|(id, ..)| id == name)
                .map_or(name.as_str(), |(.., slicer)| slicer)
                .to_string(),
            _ => String::new(),
        };
        match spec.target {
            Target::Process(name) => {
                put(&mut self.process, name, text);
                self.apply_process_extras(key, value);
            }
            Target::Filament(name) => {
                let first_layer_plates = ["", "_initial_layer"];
                for filament in &mut self.filaments {
                    match key {
                        SettingKey::BedTemp => {
                            for plate in PLATES {
                                for layer in first_layer_plates {
                                    let name = format!("{plate}_plate_temp{layer}");
                                    // A plate at 0 can't take this filament.
                                    if first_number(filament, &name).is_some_and(|t| t > 0.0) {
                                        put_filament(filament, &name, text.as_str());
                                    }
                                }
                            }
                        }
                        _ => put_filament(filament, name, text.as_str()),
                    }
                    match (key, value) {
                        (SettingKey::NozzleTemp, _) => {
                            put_filament(
                                filament,
                                "nozzle_temperature_initial_layer",
                                text.as_str(),
                            );
                        }
                        (SettingKey::ChamberTemp, SettingValue::Number(t)) => {
                            let on = flag(*t > 0.0);
                            put_filament(filament, "activate_chamber_temp_control", on);
                        }
                        (SettingKey::PartFan, SettingValue::Number(top)) => {
                            let low = first_number(filament, "fan_min_speed").unwrap_or(0.0);
                            if low > *top {
                                put_filament(filament, "fan_min_speed", text.as_str());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Target::Job => match (key, value) {
                (SettingKey::AdaptiveLayers, SettingValue::Toggle(on)) => {
                    self.adaptive_layers = Some(*on);
                }
                (SettingKey::ColorChanges, SettingValue::Bands(bands)) => {
                    self.color_changes = Some(bands.clone());
                }
                (SettingKey::Calibration, SettingValue::Toggle(on)) => {
                    self.self_test = if *on { SelfTest::On } else { SelfTest::Off };
                }
                _ => {}
            },
        }
    }

    fn apply_process_extras(&mut self, key: SettingKey, value: &SettingValue) {
        match (key, value.choice()) {
            (SettingKey::SupportStyle, Some(style)) => {
                let shape = if style == "organic" {
                    "organic"
                } else {
                    "default"
                };
                put(&mut self.process, "support_style", shape);
            }
            (SettingKey::BrimType, Some("outer" | "ears" | "auto")) => {
                // A gap that snaps off.
                put(&mut self.process, "brim_object_gap", "0.15");
            }
            _ => {}
        }
    }

    /// Whether supports, if any, grow as trees.
    pub fn trees(&self) -> bool {
        self.setting(SettingKey::SupportStyle)
            .is_some_and(|style| matches!(style.choice(), Some("tree" | "organic")))
    }

    /// What the job says now. `None` when the presets leave it out. A filament
    /// setting reads from the first filament.
    pub fn setting(&self, key: SettingKey) -> Option<SettingValue> {
        self.filament_setting(key, 0)
    }

    /// Like [`Self::setting`], for one filament of the job, from 0.
    pub fn filament_setting(&self, key: SettingKey, filament: usize) -> Option<SettingValue> {
        let spec = key.spec();
        let (profile, name) = match spec.target {
            Target::Process(name) => (&self.process, name),
            Target::Filament(name) => (self.filaments.get(filament)?, name),
            Target::Job => {
                return match key {
                    SettingKey::AdaptiveLayers => {
                        Some(self.adaptive_layers.unwrap_or(false).into())
                    }
                    SettingKey::Calibration => Some((self.self_test == SelfTest::On).into()),
                    SettingKey::ColorChanges => Some(SettingValue::Bands(
                        self.color_changes.clone().unwrap_or_default(),
                    )),
                    _ => None,
                }
            }
        };
        if key == SettingKey::BedTemp {
            // The plate the pipeline prints on. A bed left cold is 0 on both.
            let of = |plate: &str| first_number(profile, &format!("{plate}_plate_temp"));
            return of("cool")
                .filter(|t| *t > 0.0)
                .or_else(|| of("hot"))
                .map(SettingValue::Number);
        }
        match spec.kind {
            SettingKind::Toggle => first(profile, name).map(|v| (v == "1").into()),
            SettingKind::Choice(choices) => {
                let value = first(profile, name)?;
                let organic = key == SettingKey::SupportStyle
                    && value.starts_with("tree")
                    && first(profile, "support_style") == Some("organic");
                if organic {
                    return Some("organic".into());
                }
                choices
                    .iter()
                    .find(|(.., slicer)| *slicer == value)
                    .map(|(id, ..)| (*id).into())
            }
            SettingKind::Number { .. } => {
                let raw = first(profile, name)?;
                // `50%` of another setting is not a number of this one.
                if raw.ends_with('%') && key != SettingKey::Infill {
                    return None;
                }
                first_number(profile, name).map(SettingValue::Number)
            }
            SettingKind::Bands => None,
        }
    }

    /// The material of each filament, such as `PLA`.
    pub fn materials(&self) -> Vec<String> {
        self.filaments
            .iter()
            .map(|f| first(f, "filament_type").unwrap_or_default().to_string())
            .collect()
    }

    /// The active machine profile name.
    pub fn machine_name(&self) -> &str {
        first(&self.machine, "name").unwrap_or_default()
    }

    /// The active process profile name.
    pub fn process_name(&self) -> &str {
        first(&self.process, "name").unwrap_or_default()
    }

    /// The preset name of each filament in the job.
    pub fn filament_names(&self) -> Vec<String> {
        self.filaments
            .iter()
            .map(|f| first(f, "name").unwrap_or_default().to_string())
            .collect()
    }

    /// Minimum finite positive XY maximum speed (mm/s) reported by the machine profile.
    pub fn machine_max_speed_xy(&self) -> Option<f64> {
        let mut best: Option<f64> = None;
        for keys in [
            ["machine_max_speed_x", "machine_max_feedrate_x"],
            ["machine_max_speed_y", "machine_max_feedrate_y"],
        ] {
            let val = keys
                .iter()
                .find_map(|k| first_number(&self.machine, k))
                .filter(|v| *v > 0.0);
            if let Some(v) = val {
                best = Some(best.map_or(v, |b| b.min(v)));
            }
        }
        best
    }

    /// Minimum finite positive XY/extruding maximum acceleration (mm/s²) reported by the machine profile.
    pub fn machine_max_accel_xy(&self) -> Option<f64> {
        let mut best: Option<f64> = None;
        for key in [
            "machine_max_acceleration_x",
            "machine_max_acceleration_y",
            "machine_max_acceleration_extruding",
        ] {
            if let Some(v) = first_number(&self.machine, key).filter(|v| *v > 0.0) {
                best = Some(best.map_or(v, |b| b.min(v)));
            }
        }
        best
    }

    /// Maximum part-cooling fan percent allowed by a filament preset.
    pub fn filament_max_fan(&self, filament: usize) -> Option<f64> {
        first_number(self.filaments.get(filament)?, "fan_max_speed")
            .filter(|v| (0.0..=100.0).contains(v))
    }

    /// How far the printer pulls filament back when its preset doesn't say.
    pub(crate) fn printer_retraction(&self) -> Option<f64> {
        first_number(&self.machine, "retraction_length")
    }

    /// The nozzle temperatures one filament's preset allows.
    pub fn nozzle_range(&self, filament: usize) -> Option<(f64, f64)> {
        let filament = self.filaments.get(filament)?;
        let low = first_number(filament, "nozzle_temperature_range_low")?;
        let high = first_number(filament, "nozzle_temperature_range_high")?;
        (low > 0.0 && high >= low).then_some((low, high))
    }

    /// The color a filament preset names, as `#RRGGBB`.
    pub(crate) fn preset_color(&self, filament: usize) -> Option<&str> {
        first(self.filaments.get(filament)?, "default_filament_colour")
    }

    /// Set one filament's own value, for a limit that belongs to its material.
    pub(crate) fn set_filament(&mut self, filament: usize, key: SettingKey, value: f64) {
        if let (Target::Filament(name), Some(profile)) =
            (key.spec().target, self.filaments.get_mut(filament))
        {
            put_filament(profile, name, value.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ColorChange, ProfileRegistry, Purpose, Tuning};
    use super::*;

    const K2: &str = "Creality K2 Plus 0.4 nozzle";

    fn chosen(value: Value) -> Overrides {
        serde_json::from_value(value).unwrap()
    }

    fn tuned() -> ResolvedProfiles {
        let mut resolved = ProfileRegistry::bundled()
            .unwrap()
            .resolve(
                K2,
                Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
                &["Hyper PLA @K2 Plus-all"],
            )
            .unwrap();
        let tuning = Tuning {
            purpose: Purpose::Functional,
            supports: true,
            ..Tuning::default()
        };
        resolved.tune(tuning, &[]).unwrap();
        resolved
    }

    #[test]
    fn overrides_replace_only_what_they_name() {
        let mut resolved = tuned();
        let before = resolved.process.clone();
        resolved.override_settings(&Overrides::default()).unwrap();
        assert_eq!(resolved.process, before);

        let chosen = chosen(json!({
            "layerHeight": 0.16,
            "walls": 3,
            "infill": 12,
            "outerWallSpeed": 150,
            "supportStyle": "tree",
            "topLayers": null,
        }));
        resolved.override_settings(&chosen).unwrap();
        for (key, value) in [
            ("layer_height", "0.16"),
            ("support_top_z_distance", "0.32"),
            ("wall_loops", "3"),
            ("sparse_infill_density", "12%"),
            ("outer_wall_speed", "150"),
            ("support_type", "tree(auto)"),
            ("inner_wall_speed", "200"),
        ] {
            assert_eq!(resolved.process[key], value, "{key}");
        }
    }

    #[test]
    fn an_override_out_of_range_changes_nothing() {
        let mut resolved = tuned();
        let before = resolved.process.clone();
        let bad = chosen(json!({"walls": 4, "layerHeight": 0.8}));
        assert_eq!(
            resolved.override_settings(&bad).unwrap_err(),
            "Layer height must be from 0.04 to 0.4."
        );
        let bad = chosen(json!({"infill": 120}));
        assert_eq!(
            resolved.override_settings(&bad).unwrap_err(),
            "Infill must be from 0 to 100."
        );
        assert_eq!(resolved.process, before);
    }

    #[test]
    fn every_group_reaches_the_slicer_keys_and_reads_back() {
        let mut resolved = tuned();
        let all = r#"{
            "layerHeight": 0.12, "adaptiveLayers": true, "firstLayerHeight": 0.24,
            "walls": 5, "wallOrder": "innerOuterInner", "infill": 25, "infillPattern": "gyroid",
            "topLayers": 6, "bottomLayers": 4,
            "supports": true, "supportStyle": "organic", "supportAngle": 40, "supportGap": 0.2,
            "supportInterfaceLayers": 3, "supportInterfaceSpacing": 0.2, "brimType": "ears", "brimWidth": 6,
            "seam": "back", "scarfSeam": "external", "ironing": "topmost", "fuzzySkin": "external",
            "overhangSlowdown": true, "outerWallSpeed": 60, "innerWallSpeed": 120, "retraction": 0.6,
            "wipe": true, "zHop": 0.3, "maxFlow": 14, "calibration": false,
            "nozzleTemp": 225, "bedTemp": 58, "chamberTemp": 30, "partFan": 80, "auxFan": 40,
            "elephantFoot": 0.15, "xyHole": 0.05, "xyContour": -0.05,
            "flushMultiplier": 0.6, "flushIntoInfill": true, "flushIntoSupport": true, "primeVolume": 30,
            "colorChanges": [{"z": 3.0, "filament": 1}]
        }"#;
        let chosen: Overrides = serde_json::from_str(all).unwrap();
        assert_eq!(chosen.0.len(), super::super::SETTINGS.len());
        resolved.override_settings(&chosen).unwrap();
        for (key, value) in &chosen.0 {
            assert_eq!(resolved.setting(*key).as_ref(), Some(value), "{key:?}");
        }
        for (key, value) in [
            ("initial_layer_print_height", "0.24"),
            ("wall_sequence", "inner-outer-inner wall"),
            ("sparse_infill_pattern", "gyroid"),
            ("support_type", "tree(auto)"),
            ("support_style", "organic"),
            ("support_top_z_distance", "0.2"),
            ("brim_type", "brim_ears"),
            ("seam_slope_type", "external"),
            ("ironing_type", "topmost"),
            ("elefant_foot_compensation", "0.15"),
        ] {
            assert_eq!(resolved.process[key], value, "{key}");
        }
        let filament = &resolved.filaments[0];
        for (key, value) in [
            ("nozzle_temperature", "225"),
            ("nozzle_temperature_initial_layer", "225"),
            ("hot_plate_temp", "58"),
            ("chamber_temperature", "30"),
            ("activate_chamber_temp_control", "1"),
            ("filament_max_volumetric_speed", "14"),
            ("additional_cooling_fan_speed", "40"),
        ] {
            assert_eq!(filament[key], json!([value]), "{key}");
        }
        assert_eq!(
            resolved.color_changes,
            Some(vec![ColorChange {
                z: 3.0,
                filament: 1
            }])
        );
    }

    #[test]
    fn turning_supports_on_spaces_them_to_come_off_by_hand() {
        let mut resolved = tuned();
        resolved.tune(Tuning::default(), &[]).unwrap();
        assert_eq!(resolved.process["enable_support"], "0");
        resolved
            .override_settings(&chosen(
                json!({"supports": true, "supportInterfaceLayers": 3}),
            ))
            .unwrap();
        for (key, value) in [
            ("enable_support", "1"),
            ("support_top_z_distance", "0.4"),
            ("support_object_xy_distance", "0.4"),
            ("support_interface_top_layers", "3"),
            ("support_interface_spacing", "0.5"),
        ] {
            assert_eq!(resolved.process[key], value, "{key}");
        }
    }

    #[test]
    fn a_printer_refuses_what_it_does_not_have() {
        let registry = ProfileRegistry::bundled().unwrap();
        let machine = "Creality Ender-3 V2 0.4 nozzle";
        let filament = registry.compatible_filaments(machine).next().unwrap();
        let mut ender = registry.resolve(machine, None, &[filament]).unwrap();
        for (setting, why) in [
            (
                json!({"chamberTemp": 40}),
                "This printer doesn't control its chamber temperature.",
            ),
            (json!({"auxFan": 50}), "This printer has no auxiliary fan."),
            (
                json!({"colorChanges": [{"z": 2, "filament": 2}]}),
                "The color change at 2 mm uses filament 2, and the job has 1.",
            ),
        ] {
            assert_eq!(ender.override_settings(&chosen(setting)).unwrap_err(), why);
        }
        ender
            .override_settings(&chosen(json!({"chamberTemp": 0, "auxFan": 0})))
            .unwrap();
    }
}
