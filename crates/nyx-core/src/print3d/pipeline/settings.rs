//! One job's preset values, for the engines whose settings have other names.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::super::engines::EngineId;
use super::super::profiles::{engine_keys, BuildVolume, ResolvedProfiles, SettingKey as K};
use super::{invalid, SliceError};

/// The presets of a job with one filament.
pub(super) struct Settings<'a> {
    filament: &'a Map<String, Value>,
    process: &'a Map<String, Value>,
    machine: &'a Map<String, Value>,
    pub nozzle: f64,
    pub layer: f64,
    pub first_layer: f64,
    pub bed: BuildVolume,
}

/// A preset value as text. Lists have one value per extruder; `nil` leaves the
/// value to another preset.
pub(super) fn text(profile: &Map<String, Value>, key: &str) -> Option<String> {
    let value = match profile.get(key)? {
        Value::Array(list) => list.first()?,
        value => value,
    };
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => u8::from(*b).to_string(),
        _ => return None,
    };
    let text = if text == "\"\"" { String::new() } else { text };
    (!text.is_empty() && text != "nil").then_some(text)
}

impl<'a> Settings<'a> {
    pub fn new(profiles: &'a ResolvedProfiles) -> Result<Self, SliceError> {
        let mut found = Self {
            filament: &profiles.filaments[0],
            process: &profiles.process,
            machine: &profiles.machine,
            nozzle: 0.0,
            layer: 0.0,
            first_layer: 0.0,
            bed: profiles
                .build_volume()
                .ok_or_else(|| invalid("this printer has no build volume"))?,
        };
        found.nozzle = found.positive("nozzle_diameter")?;
        found.layer = found.positive("layer_height")?;
        found.first_layer = found
            .positive("initial_layer_print_height")
            .unwrap_or(found.layer);
        Ok(found)
    }

    pub fn text(&self, key: &str) -> Option<String> {
        text(self.filament, key)
            .or_else(|| text(self.process, key))
            .or_else(|| text(self.machine, key))
    }

    /// The numbers of a list such as a printer's speed limits.
    pub fn list(&self, key: &str) -> Option<String> {
        match self.machine.get(key)? {
            Value::Array(list) => {
                let list: Option<Vec<_>> = list.iter().map(Value::as_str).collect();
                Some(list?.join(","))
            }
            value => value.as_str().map(String::from),
        }
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        // A two-nozzle printer writes `0.4,0.4`.
        let text = self.text(key)?;
        text.split(',').next()?.trim().parse().ok().filter(finite)
    }

    pub fn on(&self, key: &str) -> bool {
        self.text(key).as_deref() == Some("1")
    }

    /// Presets that don't say extrude by relative lengths, as every engine of
    /// the Bambu family does by default.
    pub fn relative_extrusion(&self) -> bool {
        self.text("use_relative_e_distances").as_deref() != Some("0")
    }

    fn positive(&self, key: &str) -> Result<f64, SliceError> {
        self.number(key)
            .filter(|n| *n > 0.0)
            .ok_or_else(|| invalid(format!("the presets have no {key}")))
    }

    /// A plain number, or a percentage of `whole`. `None` when unset or zero.
    pub fn of(&self, key: &str, whole: f64) -> Option<f64> {
        let text = self.text(key)?;
        let value = match text.trim().strip_suffix('%') {
            Some(percent) => percent.trim().parse::<f64>().ok()? * whole / 100.0,
            None => text.trim().parse().ok()?,
        };
        Some(value).filter(|n| n.is_finite() && *n > 0.0)
    }

    /// A line's width, in millimetres.
    pub fn width(&self, key: &str) -> f64 {
        self.of(key, self.nozzle)
            .or_else(|| self.of("line_width", self.nozzle))
            .unwrap_or(self.nozzle * 1.125)
    }

    /// A speed in mm/s, or `other` when the presets leave it open.
    pub fn speed(&self, key: &str, other: f64) -> f64 {
        self.of(key, other).unwrap_or(other)
    }

    /// The first layer's speed. The Bambu family takes no percentage here and
    /// goes by its default instead, so the same presets do that everywhere.
    pub fn first_layer_speed(&self) -> f64 {
        self.number("initial_layer_speed")
            .filter(|speed| *speed > 0.0)
            .unwrap_or(30.0)
    }

    /// `start` with the heating a printer's own start G-code leaves to the
    /// slicer. Most presets heat up themselves.
    pub fn heated(&self, start: &str) -> String {
        let code: String = start
            .lines()
            .filter_map(|line| line.split(';').next())
            .flat_map(|line| [line, "\n"])
            .collect::<String>()
            .to_ascii_uppercase();
        let says = |words: &[&str]| words.iter().any(|word| code.contains(word));
        let bed = (!says(&["M140", "M190", "BED_TEMP"]))
            .then(|| self.bed_temperature(true))
            .flatten();
        let nozzle = (!says(&["M104", "M109", "EXTRUDER_TEMP"]))
            .then(|| self.nozzle_temperature(true))
            .flatten();
        let heat = [("M190", bed), ("M109", nozzle)];
        let heat = heat.into_iter().filter_map(|(code, degrees)| {
            degrees.map(|degrees| format!("{code} S{}\n", plain(degrees)))
        });
        heat.chain([start.to_string()]).collect()
    }

    /// The filament's own retraction setting, or else the printer's.
    pub fn retraction(&self, key: &str) -> Option<f64> {
        self.number(&format!("filament_{key}"))
            .or_else(|| self.number(key))
    }

    /// The bed temperature for the plate the printer comes with. Creality
    /// Print and OrcaSlicer use the same one when nobody picks a plate.
    pub fn bed_temperature(&self, first_layer: bool) -> Option<f64> {
        let suffix = if first_layer { "_initial_layer" } else { "" };
        let of = |plate: &str| self.number(&format!("{plate}_plate_temp{suffix}"));
        of("cool").filter(|t| *t > 0.0).or_else(|| of("hot"))
    }

    pub fn nozzle_temperature(&self, first_layer: bool) -> Option<f64> {
        let first = first_layer
            .then(|| self.number("nozzle_temperature_initial_layer"))
            .flatten();
        first.or_else(|| self.number("nozzle_temperature"))
    }

    pub fn infill(&self) -> f64 {
        self.percent("sparse_infill_density", 15.0)
    }

    /// How far infill reaches into the walls, in percent of their width.
    pub fn infill_overlap(&self) -> f64 {
        self.percent("infill_wall_overlap", 25.0)
    }

    /// A value that is always a percentage: some presets leave out the sign.
    fn percent(&self, key: &str, other: f64) -> f64 {
        self.text(key)
            .and_then(|t| t.trim().trim_end_matches('%').parse().ok())
            .filter(finite)
            .unwrap_or(other)
            .clamp(0.0, 100.0)
    }

    /// The brim's width, when there is one all around the part.
    pub fn brim(&self) -> Option<f64> {
        let kind = self.text("brim_type")?;
        matches!(kind.as_str(), "outer_only" | "outer_and_inner")
            .then(|| self.number("brim_width"))
            .flatten()
            .filter(|w| *w > 0.0)
    }

    /// The G-code that sets the filament's pressure advance on this printer.
    /// PrusaSlicer ignores a `pressure_advance` INI key, so callers inject this
    /// into start filament G-code instead.
    pub fn pressure_advance(&self) -> Option<String> {
        if !self.on("enable_pressure_advance") {
            return None;
        }
        let advance = self.number("pressure_advance")?;
        Some(match self.text("gcode_flavor").as_deref() {
            Some("klipper") => format!("SET_PRESSURE_ADVANCE ADVANCE={advance}"),
            _ => format!("M900 K{advance}"),
        })
    }

    /// Emit settings shared between the two single-filament engines. Keep
    /// measured percentages in the profiles until this last conversion.
    pub fn translated(&self, id: EngineId, mut set: impl FnMut(&str, String)) {
        let mut write = |key, value: String| {
            if let engine_keys::EngineKeySupport::Supported(binding) =
                engine_keys::resolve(engine_keys::EngineTarget::pinned(id), key, None)
            {
                for &name in binding.keys {
                    let canonical = key.spec().profile_key();
                    let mapped = (!key.measured_size() && canonical != Some(name))
                        .then(|| self.text(name))
                        .flatten();
                    set(name, mapped.unwrap_or_else(|| value.clone()));
                }
            }
        };
        let cura = id == EngineId::CuraEngine;
        let number = |key: K, default| {
            key.spec()
                .profile_key()
                .and_then(|name| self.number(name))
                .unwrap_or(default)
        };
        let ratio_unit = if cura { 100.0 } else { 1.0 };
        write(
            K::FilamentFlowRatio,
            plain(number(K::FilamentFlowRatio, 1.0) * ratio_unit),
        );
        write(
            K::BridgeFlow,
            plain(number(K::BridgeFlow, 1.0) * ratio_unit),
        );
        write(K::BridgeSpeed, plain(self.speed("bridge_speed", 50.0)));
        write(
            K::BridgeFan,
            plain(number(
                K::BridgeFan,
                self.number("fan_max_speed").unwrap_or(100.0),
            )),
        );
        write(K::MinLayerTime, plain(number(K::MinLayerTime, 5.0).round()));
        for key in [K::FilamentShrink, K::FilamentShrinkageZ] {
            let target = engine_keys::EngineTarget::pinned(id);
            if let engine_keys::EngineKeySupport::Supported(binding) =
                engine_keys::resolve(target, key, None)
            {
                let name = binding.keys[0];
                if let Some(raw) = self.text(name) {
                    let parsed = raw.parse::<f64>().ok().filter(|n| n.is_finite());
                    let already_mapped = match id {
                        EngineId::PrusaSlicer => {
                            parsed.is_some_and(|n| (-10.0..=10.0).contains(&n))
                        }
                        EngineId::CuraEngine => {
                            parsed.is_some_and(|n| (10000.0 / 150.0..=200.0).contains(&n))
                        }
                        _ => false,
                    };
                    if already_mapped {
                        write(key, raw);
                        continue;
                    }
                }
            }
            if let Some(converted) = key
                .spec()
                .profile_key()
                .and_then(|name| self.text(name))
                .and_then(|t| t.trim().trim_end_matches('%').parse().ok())
                .and_then(|size| engine_keys::shrinkage(id, size).ok())
            {
                write(key, plain(converted));
            }
        }
        let on_plate = self.on("support_on_build_plate_only");
        if cura {
            if self.on("enable_support") {
                write(
                    K::SupportOnBuildPlateOnly,
                    if on_plate { "buildplate" } else { "everywhere" }.into(),
                );
            }
        } else {
            write(K::SupportOnBuildPlateOnly, u8::from(on_plate).to_string());
            write(
                K::ReduceCrossingWall,
                u8::from(self.on("reduce_crossing_wall")).to_string(),
            );
            write(
                K::WallGenerator,
                self.text("wall_generator")
                    .filter(|w| w == "arachne")
                    .unwrap_or("classic".into()),
            );
        }
    }

    /// Everything the presets set, for the templates to look up.
    pub fn all(&self) -> BTreeMap<String, String> {
        [self.machine, self.process, self.filament]
            .into_iter()
            .flat_map(|profile| {
                profile
                    .keys()
                    .filter_map(|key| Some((key.clone(), text(profile, key)?)))
            })
            .collect()
    }
}

fn finite(n: &f64) -> bool {
    n.is_finite()
}

/// A number the way slicers write it: up to five decimals, no trailing zeros.
pub(super) fn plain(n: f64) -> String {
    let n = (n * 1e5).round() / 1e5;
    // Rust prints `-0` with its sign.
    if n == 0.0 {
        "0".into()
    } else {
        n.to_string()
    }
}
