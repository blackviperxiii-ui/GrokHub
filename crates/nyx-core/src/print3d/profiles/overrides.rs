//! Settings chosen over the presets for one slice, by the person or the AI. A
//! setting left out keeps what the process and its tuning say.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::engine_keys::{
    self, default_precise_outer_wall, EngineKeySupport, EngineTarget, KeyScope, ValueShape,
    ValueTransform,
};
use super::settings::{SettingKind, SettingValue, Target};
use super::{Profile, ResolvedProfiles, SettingKey};
use crate::creality::SelfTest;
use crate::print3d::engines::EngineId;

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
pub(in crate::print3d) const PLATES: [&str; 5] =
    ["hot", "textured", "cool", "eng", "textured_cool"];

/// Format an encoded value as a JSON value matching `shape`.
fn typed_value(encoded: &str, shape: ValueShape) -> Value {
    match shape {
        ValueShape::NativeNumber => {
            let trimmed = encoded.trim().trim_end_matches('%');
            if let Ok(i) = trimmed.parse::<i64>() {
                json!(i)
            } else if let Ok(f) = trimmed.parse::<f64>() {
                if f.is_finite() {
                    if f.fract() == 0.0 && f.abs() < i64::MAX as f64 {
                        json!(f as i64)
                    } else {
                        json!(f)
                    }
                } else {
                    json!(encoded)
                }
            } else {
                json!(encoded)
            }
        }
        ValueShape::NativeBool => match encoded {
            "1" | "true" => json!(true),
            "0" | "false" => json!(false),
            _ => json!(encoded),
        },
        ValueShape::ScalarString | ValueShape::ListString => json!(encoded),
    }
}

/// Infer the element shape of an existing JSON array from its first non-nil entry.
fn array_elem_shape(list: &[Value], fallback: ValueShape) -> ValueShape {
    for item in list {
        match item {
            Value::String(s) if s == "nil" || s.is_empty() => continue,
            Value::String(_) => return ValueShape::ScalarString,
            Value::Number(_) => return ValueShape::NativeNumber,
            Value::Bool(_) => return ValueShape::NativeBool,
            _ => continue,
        }
    }
    fallback
}

/// Write a value preserving the preset's shape (list vs scalar, native number/bool/string).
/// When `target_index` is given for a list, only that entry is updated and untouched
/// entries (including `"nil"`) are preserved.
fn write_value(
    profile: &mut Profile,
    key: &str,
    encoded: &str,
    default_shape: ValueShape,
    target_index: Option<usize>,
) {
    let next = match profile.get(key) {
        Some(Value::Array(list)) => {
            let elem_shape = array_elem_shape(list, ValueShape::ScalarString);
            let mut out = list.clone();
            let idx = target_index.unwrap_or(0);
            if idx >= out.len() {
                out.resize(idx + 1, json!("nil"));
            }
            out[idx] = typed_value(encoded, elem_shape);
            Value::Array(out)
        }
        Some(Value::Number(_)) => typed_value(encoded, ValueShape::NativeNumber),
        Some(Value::Bool(_)) => typed_value(encoded, ValueShape::NativeBool),
        Some(Value::String(_)) => json!(encoded),
        Some(_) | None => match default_shape {
            ValueShape::ListString => {
                let idx = target_index.unwrap_or(0);
                if idx == 0 {
                    json!([encoded])
                } else {
                    let mut out = vec![json!("nil"); idx + 1];
                    out[idx] = json!(encoded);
                    Value::Array(out)
                }
            }
            ValueShape::ScalarString => json!(encoded),
            ValueShape::NativeNumber => typed_value(encoded, ValueShape::NativeNumber),
            ValueShape::NativeBool => typed_value(encoded, ValueShape::NativeBool),
        },
    };
    profile.insert(key.into(), next);
}

/// Write a process value keeping the existing shape (list stays list, scalar stays scalar).
fn put(profile: &mut Profile, key: &str, value: impl Into<String>) {
    let value = value.into();
    write_value(profile, key, &value, ValueShape::ScalarString, Some(0));
}

/// Filament settings default to lists when missing, preserving scalar or existing list entries.
fn put_filament(profile: &mut Profile, key: &str, value: impl Into<String>) {
    let value = value.into();
    write_value(profile, key, &value, ValueShape::ListString, Some(0));
}

/// The first value of a setting, whether the preset has a list, scalar string, number, or bool.
fn first_owned(profile: &Profile, key: &str) -> Option<String> {
    let val = match profile.get(key)? {
        Value::Array(list) => list.first()?,
        value => value,
    };
    let text = match val {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        _ => return None,
    };
    (!text.is_empty() && text != "nil").then_some(text)
}

/// The first string value of a setting when stored as a string or array of strings.
fn first<'a>(profile: &'a Profile, key: &str) -> Option<&'a str> {
    match profile.get(key)? {
        Value::Array(list) => list.first()?.as_str(),
        value => value.as_str(),
    }
    .filter(|v| !v.is_empty() && *v != "nil")
}

fn first_number(profile: &Profile, key: &str) -> Option<f64> {
    let owned = first_owned(profile, key)?;
    let text = owned.trim().trim_end_matches('%');
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

fn read_bool(profile: &Profile, key: &str) -> Option<bool> {
    match first_owned(profile, key)?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn flag(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

fn encode_value(key: SettingKey, value: &SettingValue, transform: ValueTransform) -> String {
    let spec = key.spec();
    match (transform, spec.kind, value) {
        (ValueTransform::CuraSupportPlacement, _, SettingValue::Toggle(on)) => {
            if *on { "buildplate" } else { "everywhere" }.to_string()
        }
        (ValueTransform::PrusaScarfPlacement, _, SettingValue::Choice(choice)) => {
            match choice.as_str() {
                "external" => "contours",
                "all" => "everywhere",
                _ => "nowhere",
            }
            .to_string()
        }
        (ValueTransform::WholeInt, _, SettingValue::Number(n)) => {
            format!("{}", n.round() as i64)
        }
        (ValueTransform::ShrinkageAmount, _, SettingValue::Number(n)) => (100.0 - n).to_string(),
        (ValueTransform::InverseMeasuredSize, _, SettingValue::Number(n)) => {
            (10000.0 / n).to_string()
        }
        (ValueTransform::PercentSuffix, _, SettingValue::Number(n)) => format!("{n}%"),
        (ValueTransform::RatioToPercent, _, SettingValue::Number(n)) => {
            let pct = (n * 100.0 * 1000.0).round() / 1000.0;
            pct.to_string()
        }
        (ValueTransform::BoolWord, _, SettingValue::Toggle(on)) => {
            if *on { "true" } else { "false" }.to_string()
        }
        (_, _, SettingValue::Toggle(on)) => flag(*on).to_string(),
        (_, _, SettingValue::Number(n)) if key == SettingKey::Infill => format!("{n}%"),
        (_, _, SettingValue::Number(n)) => n.to_string(),
        (_, SettingKind::Choice(choices), SettingValue::Choice(name)) => choices
            .iter()
            .find(|(id, ..)| id == name)
            .map_or(name.as_str(), |(.., slicer)| slicer)
            .to_string(),
        _ => String::new(),
    }
}

fn decode_scarf_choice(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "nowhere" => Some("none"),
        "external" | "contour" | "contours" => Some("external"),
        "all" | "contour_and_hole" | "everywhere" => Some("all"),
        _ => None,
    }
}

fn encode_bambu_filament_scarf(choice: &str) -> &'static str {
    match choice {
        "external" => "contour",
        "all" => "contour_and_hole",
        _ => "none",
    }
}

impl ResolvedProfiles {
    /// Read the raw process string value for a key (if present and non-empty).
    pub(crate) fn raw_process_str(&self, key: &str) -> Option<&str> {
        first(&self.process, key)
    }

    /// Millimetres.
    pub fn nozzle(&self) -> f64 {
        first_number(&self.machine, "nozzle_diameter")
            .filter(|d| *d > 0.0)
            .unwrap_or(0.4)
    }

    /// Printer model or profile name, for printer-specific advisories.
    pub fn printer_label(&self) -> String {
        first(&self.machine, "printer_model")
            .or_else(|| first(&self.machine, "name"))
            .unwrap_or_default()
            .to_string()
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

    /// Apply the chosen settings over the tuned process using the pinned OrcaSlicer key map.
    /// One bad value leaves everything as it was.
    pub fn override_settings(&mut self, chosen: &Overrides) -> Result<(), String> {
        let target = EngineTarget::pinned(EngineId::OrcaSlicer);
        self.override_settings_for(target, chosen)?;
        Ok(())
    }

    /// Apply chosen settings routed through `engine_keys` for `target`.
    /// Unsupported keys write nothing and are returned as diagnostics.
    pub fn override_settings_for(
        &mut self,
        target: EngineTarget,
        chosen: &Overrides,
    ) -> Result<Vec<String>, String> {
        for (key, value) in &chosen.0 {
            self.check_setting(*key, value)?;
        }
        let supported = first_owned(&self.process, "enable_support").as_deref() == Some("1");
        let mut skipped = Vec::new();
        for (key, value) in &chosen.0 {
            if let Some(reason) = self.apply_for(target, *key, value, None) {
                skipped.push(reason);
            }
        }
        let turned_on =
            !supported && first_owned(&self.process, "enable_support").as_deref() == Some("1");
        if turned_on {
            self.easy_supports(|key| chosen.0.contains_key(&key));
        } else if supported
            && chosen.0.contains_key(&SettingKey::LayerHeight)
            && !chosen.0.contains_key(&SettingKey::SupportGap)
        {
            self.easy_gap();
        }
        Ok(skipped)
    }

    /// Apply a single override to a specific filament entry (0-based) without clobbering
    /// other filament entries or `"nil"` slots.
    pub fn apply_filament_override_for(
        &mut self,
        target: EngineTarget,
        filament_idx: usize,
        key: SettingKey,
        value: &SettingValue,
    ) -> Result<Option<String>, String> {
        self.check_setting(key, value)?;
        if filament_idx >= self.filaments.len() {
            return Err(format!(
                "Filament {} is out of range (job has {}).",
                filament_idx + 1,
                self.filaments.len()
            ));
        }
        Ok(self.apply_for(target, key, value, Some(filament_idx)))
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

    fn apply_for(
        &mut self,
        target: EngineTarget,
        key: SettingKey,
        value: &SettingValue,
        filament_only: Option<usize>,
    ) -> Option<String> {
        let binding = match engine_keys::resolve(target, key, Some(value)) {
            EngineKeySupport::Supported(b) => b,
            EngineKeySupport::Unsupported { reason } => return Some(reason),
        };
        // P2: Bambu Studio per-filament scarf settings take precedence when
        // override_filament_scarf_seam_setting is false.
        if target.engine == EngineId::BambuStudio && key == SettingKey::ScarfSeam {
            let override_on =
                read_bool(&self.process, "override_filament_scarf_seam_setting").unwrap_or(false);
            let filament_controls = self
                .filaments
                .iter()
                .any(|f| f.contains_key("filament_scarf_seam_type"));
            if !override_on && filament_controls {
                let encoded = encode_bambu_filament_scarf(value.choice().unwrap_or("none"));
                let range: Vec<usize> = match filament_only {
                    Some(i) => vec![i],
                    None => (0..self.filaments.len()).collect(),
                };
                for idx in range {
                    if let Some(filament) = self.filaments.get_mut(idx) {
                        write_value(
                            filament,
                            "filament_scarf_seam_type",
                            encoded,
                            ValueShape::ListString,
                            Some(0),
                        );
                    }
                }
                return None;
            }
        }
        let text = encode_value(key, value, binding.transform);
        match binding.scope {
            KeyScope::Process => {
                // On Cura, keep Orca-format keys untouched when writing via process map
                // only for the resolved keys.
                for name in binding.keys {
                    write_value(
                        &mut self.process,
                        name,
                        &text,
                        binding.default_shape,
                        filament_only,
                    );
                }
                for (comp_key, comp_val) in binding.companions {
                    // Preserve existing custom model string when turning small-area flow on.
                    if *comp_key == "small_area_infill_flow_compensation_model"
                        && self.process.contains_key(*comp_key)
                    {
                        continue;
                    }
                    let shape = if *comp_val == "true" || *comp_val == "false" {
                        ValueShape::NativeBool
                    } else {
                        ValueShape::ScalarString
                    };
                    write_value(&mut self.process, comp_key, comp_val, shape, Some(0));
                }
                self.apply_process_extras(target, key, value);
            }
            KeyScope::Filament => {
                let first_layer_plates = ["", "_initial_layer"];
                let indices: Vec<usize> = match filament_only {
                    Some(i) => vec![i],
                    None => (0..self.filaments.len()).collect(),
                };
                for idx in indices {
                    let Some(filament) = self.filaments.get_mut(idx) else {
                        continue;
                    };
                    match key {
                        SettingKey::BedTemp
                            if matches!(
                                target.engine,
                                EngineId::OrcaSlicer
                                    | EngineId::BambuStudio
                                    | EngineId::CrealityPrint
                            ) =>
                        {
                            for plate in PLATES {
                                for layer in first_layer_plates {
                                    let name = format!("{plate}_plate_temp{layer}");
                                    // A plate at 0 can't take this filament.
                                    if first_number(filament, &name).is_some_and(|t| t > 0.0) {
                                        write_value(
                                            filament,
                                            &name,
                                            &text,
                                            binding.default_shape,
                                            Some(0),
                                        );
                                    }
                                }
                            }
                        }
                        _ => {
                            for name in binding.keys {
                                write_value(filament, name, &text, binding.default_shape, Some(0));
                            }
                        }
                    }
                    if matches!(
                        target.engine,
                        EngineId::OrcaSlicer | EngineId::BambuStudio | EngineId::CrealityPrint
                    ) {
                        for (comp_key, comp_val) in binding.companions {
                            write_value(
                                filament,
                                comp_key,
                                comp_val,
                                ValueShape::ListString,
                                Some(0),
                            );
                        }
                        if key == SettingKey::BridgeFan
                            && target.engine == EngineId::OrcaSlicer
                            && target.version >= super::EngineVersion::new(2, 3, 0)
                        {
                            put_filament(filament, "internal_bridge_fan_speed", text.as_str());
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
                    } else if target.engine == EngineId::CuraEngine {
                        for (comp_key, comp_val) in binding.companions {
                            let shape = if *comp_val == "true" || *comp_val == "false" {
                                ValueShape::NativeBool
                            } else {
                                ValueShape::ScalarString
                            };
                            write_value(&mut self.process, comp_key, comp_val, shape, Some(0));
                        }
                    }
                }
            }
            KeyScope::Job => match (key, value) {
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
        None
    }

    fn apply_process_extras(
        &mut self,
        target: EngineTarget,
        key: SettingKey,
        value: &SettingValue,
    ) {
        if !matches!(
            target.engine,
            EngineId::OrcaSlicer | EngineId::BambuStudio | EngineId::CrealityPrint
        ) {
            return;
        }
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

    /// What the job says now for the pinned OrcaSlicer target. `None` when the presets leave it out.
    pub fn setting(&self, key: SettingKey) -> Option<SettingValue> {
        self.filament_setting_for(EngineTarget::pinned(EngineId::OrcaSlicer), key, 0)
    }

    /// What the job says now for `target`.
    pub fn setting_for(&self, target: EngineTarget, key: SettingKey) -> Option<SettingValue> {
        self.filament_setting_for(target, key, 0)
    }

    /// Like [`Self::setting`], for one filament of the job, from 0.
    pub fn filament_setting(&self, key: SettingKey, filament: usize) -> Option<SettingValue> {
        self.filament_setting_for(EngineTarget::pinned(EngineId::OrcaSlicer), key, filament)
    }

    /// Engine- and version-aware setting read for one filament (0-based).
    pub fn filament_setting_for(
        &self,
        target: EngineTarget,
        key: SettingKey,
        filament: usize,
    ) -> Option<SettingValue> {
        let binding = match engine_keys::resolve(target, key, None) {
            EngineKeySupport::Supported(b) => b,
            EngineKeySupport::Unsupported { .. } => return None,
        };
        // P1: precise_outer_wall reads from resolved preset, falling back to engine/version default.
        if key == SettingKey::PreciseOuterWall {
            if let Some(val) = read_bool(&self.process, "precise_outer_wall") {
                return Some(val.into());
            }
            return default_precise_outer_wall(target).map(SettingValue::Toggle);
        }
        // P2: Bambu per-filament scarf precedence.
        if target.engine == EngineId::BambuStudio && key == SettingKey::ScarfSeam {
            let override_on =
                read_bool(&self.process, "override_filament_scarf_seam_setting").unwrap_or(false);
            if !override_on {
                if let Some(fil_raw) = self
                    .filaments
                    .get(filament)
                    .and_then(|f| first_owned(f, "filament_scarf_seam_type"))
                {
                    if let Some(choice) = decode_scarf_choice(&fil_raw) {
                        return Some(choice.into());
                    }
                }
            }
            if let Some(proc_raw) = first_owned(&self.process, "seam_slope_type") {
                if let Some(choice) = decode_scarf_choice(&proc_raw) {
                    return Some(choice.into());
                }
            }
            return None;
        }
        if target.engine == EngineId::PrusaSlicer && key == SettingKey::ScarfSeam {
            if let Some(raw) = first_owned(&self.process, "scarf_seam_placement")
                .or_else(|| first_owned(&self.process, "seam_slope_type"))
            {
                return decode_scarf_choice(&raw).map(Into::into);
            }
            return None;
        }

        let spec = key.spec();
        let (profile, name) = match binding.scope {
            KeyScope::Process => (&self.process, *binding.keys.first()?),
            KeyScope::Filament => (self.filaments.get(filament)?, *binding.keys.first()?),
            KeyScope::Job => {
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
        if key == SettingKey::BedTemp
            && matches!(
                target.engine,
                EngineId::OrcaSlicer | EngineId::BambuStudio | EngineId::CrealityPrint
            )
        {
            // The plate the pipeline prints on. A bed left cold is 0 on both.
            let of = |plate: &str| first_number(profile, &format!("{plate}_plate_temp"));
            return of("cool")
                .filter(|t| *t > 0.0)
                .or_else(|| of("hot"))
                .map(SettingValue::Number);
        }
        match spec.kind {
            SettingKind::Toggle => {
                if binding.transform == ValueTransform::CuraSupportPlacement {
                    return first_owned(profile, name)
                        .map(|v| (v.eq_ignore_ascii_case("buildplate")).into());
                }
                read_bool(profile, name).map(SettingValue::Toggle)
            }
            SettingKind::Choice(choices) => {
                let value = first_owned(profile, name)?;
                let organic = key == SettingKey::SupportStyle
                    && value.starts_with("tree")
                    && first(&self.process, "support_style") == Some("organic");
                if organic {
                    return Some("organic".into());
                }
                choices
                    .iter()
                    .find(|(.., slicer)| *slicer == value)
                    .map(|(id, ..)| (*id).into())
            }
            SettingKind::Number { .. } => {
                let raw = first_owned(profile, name)?;
                // `50%` of another setting is not a number of this one.
                if raw.ends_with('%') && key != SettingKey::Infill && !key.measured_size() {
                    return None;
                }
                let num = first_number(profile, name)?;
                let num = match binding.transform {
                    ValueTransform::RatioToPercent => ((num / 100.0) * 1000.0).round() / 1000.0,
                    ValueTransform::ShrinkageAmount => 100.0 - num,
                    ValueTransform::InverseMeasuredSize => 10000.0 / num,
                    _ => num,
                };
                Some(SettingValue::Number(num))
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

    /// A raw filament number from either a scalar or a list entry.
    pub(crate) fn filament_raw_number(&self, filament: usize, key: &str) -> Option<f64> {
        first_number(self.filaments.get(filament)?, key)
    }

    /// A raw filament bool (`1`/`true`/`0`/`false`).
    pub(crate) fn filament_raw_bool(&self, filament: usize, key: &str) -> Option<bool> {
        read_bool(self.filaments.get(filament)?, key)
    }

    /// Chamber temperature from either `chamber_temperature` or the plural form.
    pub(crate) fn chamber_temp_raw(&self, filament: usize) -> Option<f64> {
        self.filament_raw_number(filament, "chamber_temperature")
            .or_else(|| self.filament_raw_number(filament, "chamber_temperatures"))
    }

    /// Profile part-fan maximum for one filament, when the preset names one.
    pub(crate) fn part_fan_max(&self, filament: usize) -> Option<f64> {
        self.filament_raw_number(filament, "fan_max_speed")
    }

    /// Printer/process layer-height ceiling when the profile names one.
    pub(crate) fn max_layer_height(&self) -> Option<f64> {
        first_number(&self.machine, "max_layer_height")
            .or_else(|| first_number(&self.process, "max_layer_height"))
            .filter(|h| *h > 0.0)
    }

    /// Number of raft layers configured on the process profile (0 when raft is off).
    pub(crate) fn raft_layers(&self) -> f64 {
        first_number(&self.process, "raft_layers")
            .unwrap_or(0.0)
            .max(0.0)
    }

    /// Whether a raft is enabled on the process profile.
    pub(crate) fn has_raft(&self) -> bool {
        self.raft_layers() > 0.0
    }

    #[cfg(test)]
    pub(crate) fn set_process_raw(&mut self, key: &str, value: Value) {
        self.process.insert(key.to_string(), value);
    }

    /// Set one filament's own value, for a limit that belongs to its material.
    pub(crate) fn set_filament(&mut self, filament: usize, key: SettingKey, value: f64) {
        if let (Target::Filament(name), Some(profile)) =
            (key.spec().target, self.filaments.get_mut(filament))
        {
            let text = if key.measured_size() {
                format!("{value}%")
            } else {
                value.to_string()
            };
            put_filament(profile, name, text);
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
            "walls": 5, "wallOrder": "innerOuterInner", "wallGenerator": "arachne",
            "preciseOuterWall": true, "smallAreaFlow": true,
            "infill": 25, "infillPattern": "gyroid",
            "topLayers": 6, "bottomLayers": 4,
            "supports": true, "supportStyle": "organic", "supportAngle": 40, "supportGap": 0.2,
            "supportInterfaceLayers": 3, "supportInterfaceSpacing": 0.2, "supportOnBuildPlateOnly": true,
            "brimType": "ears", "brimWidth": 6,
            "seam": "back", "scarfSeam": "external", "ironing": "topmost", "fuzzySkin": "external",
            "reduceCrossingWall": true,
            "overhangSlowdown": true, "outerWallSpeed": 60, "innerWallSpeed": 120,
            "bridgeSpeed": 35, "bridgeFlow": 0.95,
            "retraction": 0.6, "wipe": true, "zHop": 0.3, "maxFlow": 14, "minPrintSpeed": 12,
            "calibration": false,
            "nozzleTemp": 225, "bedTemp": 58, "chamberTemp": 30, "partFan": 80, "auxFan": 40,
            "minLayerTime": 8, "bridgeFan": 90, "internalBridgeFan": 70,
            "elephantFoot": 0.15, "xyHole": 0.05, "xyContour": -0.05,
            "filamentFlowRatio": 0.98, "filamentShrinkageZ": 99.5,
            "flushMultiplier": 0.6, "flushIntoInfill": true, "flushIntoSupport": true, "primeVolume": 30,
            "filamentShrink": 99,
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
            ("wall_generator", "arachne"),
            ("precise_outer_wall", "1"),
            ("small_area_infill_flow_compensation", "1"),
            ("sparse_infill_pattern", "gyroid"),
            ("support_type", "tree(auto)"),
            ("support_style", "organic"),
            ("support_top_z_distance", "0.2"),
            ("support_on_build_plate_only", "1"),
            ("brim_type", "brim_ears"),
            ("seam_slope_type", "external"),
            ("ironing_type", "topmost"),
            ("reduce_crossing_wall", "1"),
            ("bridge_speed", "35"),
            ("bridge_flow", "0.95"),
            ("elefant_foot_compensation", "0.15"),
        ] {
            assert_eq!(resolved.process[key], value, "{key}");
        }
        let filament = &resolved.filaments[0];
        for (key, value) in [
            ("nozzle_temperature", "225"),
            ("nozzle_temperature_initial_layer", "225"),
            ("hot_plate_temp", "58"),
            ("filament_max_volumetric_speed", "14"),
            ("slow_down_min_speed", "12"),
            ("additional_cooling_fan_speed", "40"),
            ("slow_down_layer_time", "8"),
            ("overhang_fan_speed", "90"),
            ("internal_bridge_fan_speed", "70"),
            ("filament_flow_ratio", "0.98"),
            ("filament_shrinkage_compensation_z", "99.5%"),
        ] {
            assert_eq!(first(filament, key), Some(value), "{key}");
        }
        // Bundled Creality K2 Plus Hyper PLA preset stores these three keys as scalar strings, so shape preservation keeps them scalar.
        for (key, value) in [
            ("chamber_temperature", "30"),
            ("activate_chamber_temp_control", "1"),
            ("enable_overhang_bridge_fan", "1"),
        ] {
            assert_eq!(filament[key], json!(value), "{key}");
        }
        for forbidden in super::super::FORBIDDEN_BAMBU_FAMILY_KEYS {
            assert!(
                !resolved.process.contains_key(*forbidden),
                "process has {forbidden}"
            );
            assert!(
                !filament.contains_key(*forbidden),
                "filament has {forbidden}"
            );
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
    fn overrides_preserve_shape_across_engines_and_target_single_filament() {
        use super::super::EngineVersion;
        let orca25 = EngineTarget::new(EngineId::OrcaSlicer, EngineVersion::new(2, 5, 4));
        let orca22 = EngineTarget::new(EngineId::OrcaSlicer, EngineVersion::new(2, 2, 0));
        let bambu029 = EngineTarget::new(EngineId::BambuStudio, EngineVersion::new(2, 9, 2));
        let creality = EngineTarget::new(EngineId::CrealityPrint, EngineVersion::new(7, 3, 3));
        let prusa = EngineTarget::new(EngineId::PrusaSlicer, EngineVersion::new(2, 9, 8));
        let cura = EngineTarget::new(EngineId::CuraEngine, EngineVersion::new(5, 14, 1));

        // Orca 2.5 missing bridge_speed defaults to list; Orca 2.2 defaults to scalar.
        let mut o25 = tuned();
        o25.process.remove("bridge_speed");
        o25.override_settings_for(orca25, &chosen(json!({"bridgeSpeed": 42})))
            .unwrap();
        assert_eq!(o25.process["bridge_speed"], json!(["42"]));

        let mut o22 = tuned();
        o22.process.remove("bridge_speed");
        o22.override_settings_for(orca22, &chosen(json!({"bridgeSpeed": 42})))
            .unwrap();
        assert_eq!(o22.process["bridge_speed"], json!("42"));

        // Existing list stays list; existing scalar stays scalar.
        let mut keep_list = tuned();
        keep_list
            .process
            .insert("bridge_speed".into(), json!(["25", "nil"]));
        keep_list
            .override_settings_for(orca25, &chosen(json!({"bridgeSpeed": 42})))
            .unwrap();
        assert_eq!(keep_list.process["bridge_speed"], json!(["42", "nil"]));

        let mut keep_scalar = tuned();
        keep_scalar
            .process
            .insert("bridge_speed".into(), json!("25"));
        keep_scalar
            .override_settings_for(orca25, &chosen(json!({"bridgeSpeed": 42})))
            .unwrap();
        assert_eq!(keep_scalar.process["bridge_speed"], json!("42"));

        // Bambu writes whole-second integer for min layer time and preserves nil entries.
        let mut bambu = tuned();
        bambu.filaments[0].insert("slow_down_layer_time".into(), json!(["5", "nil"]));
        let skipped = bambu
            .override_settings_for(
                bambu029,
                &chosen(
                    json!({"minLayerTime": 7.6, "smallAreaFlow": true, "internalBridgeFan": 80}),
                ),
            )
            .unwrap();
        assert_eq!(
            bambu.filaments[0]["slow_down_layer_time"],
            json!(["8", "nil"])
        );
        assert_eq!(skipped.len(), 2);
        assert!(!bambu
            .process
            .contains_key("small_area_infill_flow_compensation"));
        assert!(!bambu.filaments[0].contains_key("internal_bridge_fan_speed"));

        // Creality-format keeps Orca names and list default for bridge_speed >= 7.3.3.
        let mut creal = tuned();
        creal.process.remove("bridge_speed");
        creal
            .override_settings_for(
                creality,
                &chosen(json!({"bridgeSpeed": 30, "reduceCrossingWall": true})),
            )
            .unwrap();
        assert_eq!(creal.process["bridge_speed"], json!(["30"]));
        assert_eq!(creal.process["reduce_crossing_wall"], json!("1"));

        // PrusaSlicer writes renamed keys, whole-second int min layer time, and scarf_seam_placement.
        let mut pr = tuned();
        pr.process.remove("precise_outer_wall");
        pr.override_settings_for(
            prusa,
            &chosen(json!({"minLayerTime": 6.4, "bridgeFlow": 0.9, "scarfSeam": "external", "preciseOuterWall": true})),
        )
        .unwrap();
        assert_eq!(pr.filaments[0]["slowdown_below_layer_time"], json!("6"));
        assert_eq!(pr.process["bridge_flow_ratio"], json!("0.9"));
        assert_eq!(pr.process["scarf_seam_placement"], json!("contours"));
        assert!(!pr.process.contains_key("precise_outer_wall"));

        // Cura writes native numbers/bools and percent flow values.
        let mut cu = tuned();
        cu.override_settings_for(
            cura,
            &chosen(json!({"bridgeSpeed": 35, "bridgeFlow": 0.95, "supportOnBuildPlateOnly": true, "filamentFlowRatio": 0.98, "supports": true})),
        )
        .unwrap();
        assert_eq!(cu.process["bridge_skin_speed"], json!(35));
        assert_eq!(cu.process["bridge_wall_speed"], json!(35));
        assert_eq!(cu.process["bridge_skin_material_flow"], json!(95));
        assert_eq!(cu.process["bridge_settings_enabled"], json!(true));
        assert_eq!(cu.process["support_type"], json!("buildplate"));
        assert_eq!(cu.process["support_enable"], json!(true));
        assert_eq!(cu.filaments[0]["material_flow"], json!(98));

        // Two-filament test modifies only the targeted entry and leaves the other untouched.
        let mut two = ProfileRegistry::bundled()
            .unwrap()
            .resolve(
                K2,
                Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
                &["Hyper PLA @K2 Plus-all", "Hyper PLA @K2 Plus-all"],
            )
            .unwrap();
        two.filaments[0].insert("filament_flow_ratio".into(), json!(["0.98", "nil"]));
        two.filaments[1].insert("filament_flow_ratio".into(), json!(["0.95", "nil"]));
        two.apply_filament_override_for(orca25, 1, SettingKey::FilamentFlowRatio, &1.02.into())
            .unwrap();
        assert_eq!(
            two.filaments[0]["filament_flow_ratio"],
            json!(["0.98", "nil"])
        );
        assert_eq!(
            two.filaments[1]["filament_flow_ratio"],
            json!(["1.02", "nil"])
        );
    }

    #[test]
    fn precise_outer_wall_reads_preset_or_version_default() {
        use super::super::EngineVersion;
        let orca230 = EngineTarget::new(EngineId::OrcaSlicer, EngineVersion::new(2, 3, 0));
        let orca254 = EngineTarget::new(EngineId::OrcaSlicer, EngineVersion::new(2, 5, 4));
        let bambu029 = EngineTarget::new(EngineId::BambuStudio, EngineVersion::new(2, 9, 2));

        let mut p = tuned();
        p.process.remove("precise_outer_wall");
        assert_eq!(
            p.setting_for(orca230, SettingKey::PreciseOuterWall),
            Some(false.into())
        );
        assert_eq!(
            p.setting_for(orca254, SettingKey::PreciseOuterWall),
            Some(true.into())
        );
        assert_eq!(
            p.setting_for(bambu029, SettingKey::PreciseOuterWall),
            Some(false.into())
        );

        p.process.insert("precise_outer_wall".into(), json!("1"));
        assert_eq!(
            p.setting_for(orca230, SettingKey::PreciseOuterWall),
            Some(true.into())
        );
        assert_eq!(
            p.setting_for(bambu029, SettingKey::PreciseOuterWall),
            Some(true.into())
        );

        p.process.insert("precise_outer_wall".into(), json!("0"));
        assert_eq!(
            p.setting_for(orca254, SettingKey::PreciseOuterWall),
            Some(false.into())
        );
    }

    #[test]
    fn bambu_scarf_respects_override_filament_scarf_seam_setting() {
        use super::super::EngineVersion;
        let bambu029 = EngineTarget::new(EngineId::BambuStudio, EngineVersion::new(2, 9, 2));
        let mut p = tuned();
        p.process.insert("seam_slope_type".into(), json!("none"));
        p.process
            .insert("override_filament_scarf_seam_setting".into(), json!("0"));
        p.filaments[0].insert("filament_scarf_seam_type".into(), json!(["contour"]));

        // Override off: filament-level setting wins for reads and writes.
        assert_eq!(
            p.setting_for(bambu029, SettingKey::ScarfSeam),
            Some("external".into())
        );
        p.override_settings_for(bambu029, &chosen(json!({"scarfSeam": "all"})))
            .unwrap();
        assert_eq!(
            p.filaments[0]["filament_scarf_seam_type"],
            json!(["contour_and_hole"])
        );
        assert_eq!(p.process["seam_slope_type"], json!("none"));

        // Override on: process-level setting wins for reads and writes.
        p.process
            .insert("override_filament_scarf_seam_setting".into(), json!("1"));
        assert_eq!(
            p.setting_for(bambu029, SettingKey::ScarfSeam),
            Some("none".into())
        );
        p.override_settings_for(bambu029, &chosen(json!({"scarfSeam": "external"})))
            .unwrap();
        assert_eq!(p.process["seam_slope_type"], json!("external"));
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
