//! Every slicer setting Print Lab can change, in one table: what it is called,
//! which group it sits in, what it takes, and which preset keys it writes.
//! Overrides, provenance, safety checks and the agent tool all read this table.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The groups Print Lab shows, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingGroup {
    Quality,
    Strength,
    Supports,
    Surface,
    Speed,
    Temperature,
    Fit,
    Multicolor,
}

impl SettingGroup {
    pub const ALL: [Self; 8] = [
        Self::Quality,
        Self::Strength,
        Self::Supports,
        Self::Surface,
        Self::Speed,
        Self::Temperature,
        Self::Fit,
        Self::Multicolor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Quality => "Quality & Layers",
            Self::Strength => "Strength & Infill",
            Self::Supports => "Supports & Bed Adhesion",
            Self::Surface => "Surface & Seams",
            Self::Speed => "Speed & Anti-Stringing",
            Self::Temperature => "Temperatures & Cooling",
            Self::Fit => "Dimensional Fit",
            Self::Multicolor => "Multicolor & Waste",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingKey {
    LayerHeight,
    AdaptiveLayers,
    FirstLayerHeight,
    Walls,
    WallOrder,
    WallGenerator,
    PreciseOuterWall,
    SmallAreaFlow,
    Infill,
    InfillPattern,
    TopLayers,
    BottomLayers,
    Supports,
    SupportStyle,
    SupportAngle,
    SupportGap,
    SupportInterfaceLayers,
    SupportInterfaceSpacing,
    SupportOnBuildPlateOnly,
    BrimType,
    BrimWidth,
    Seam,
    ScarfSeam,
    Ironing,
    FuzzySkin,
    ReduceCrossingWall,
    OverhangSlowdown,
    OuterWallSpeed,
    InnerWallSpeed,
    BridgeSpeed,
    BridgeFlow,
    Retraction,
    Wipe,
    ZHop,
    MaxFlow,
    MinPrintSpeed,
    Calibration,
    NozzleTemp,
    BedTemp,
    ChamberTemp,
    PartFan,
    AuxFan,
    MinLayerTime,
    BridgeFan,
    InternalBridgeFan,
    ElephantFoot,
    XyHole,
    XyContour,
    FilamentFlowRatio,
    FilamentShrink,
    FilamentShrinkageZ,
    FlushMultiplier,
    FlushIntoInfill,
    FlushIntoSupport,
    PrimeVolume,
    ColorChanges,
}

/// Switch to another filament from a height up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorChange {
    /// Millimetres above the bed.
    pub z: f64,
    /// The filament from there up, from 1.
    pub filament: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    Toggle(bool),
    Number(f64),
    Choice(String),
    Bands(Vec<ColorChange>),
}

impl SettingValue {
    pub fn number(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn is_on(&self) -> bool {
        matches!(self, Self::Toggle(true))
    }

    pub fn choice(&self) -> Option<&str> {
        match self {
            Self::Choice(name) => Some(name),
            _ => None,
        }
    }
}

impl From<bool> for SettingValue {
    fn from(on: bool) -> Self {
        Self::Toggle(on)
    }
}

impl From<f64> for SettingValue {
    fn from(number: f64) -> Self {
        Self::Number(number)
    }
}

impl From<&str> for SettingValue {
    fn from(choice: &str) -> Self {
        Self::Choice(choice.into())
    }
}

/// One choice: our name, the words for it, and the slicer's own value.
pub(super) type Choice = (&'static str, &'static str, &'static str);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    Number {
        min: f64,
        max: f64,
        whole: bool,
        unit: &'static str,
    },
    Toggle,
    Choice(&'static [Choice]),
    Bands,
}

/// Which part of the job a setting changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Process(&'static str),
    /// Every filament of the job.
    Filament(&'static str),
    /// Print Lab itself, or the job file.
    Job,
}

#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub key: SettingKey,
    pub group: SettingGroup,
    pub label: &'static str,
    pub kind: SettingKind,
    pub(super) target: Target,
}

impl SettingSpec {
    pub(crate) fn profile_key(&self) -> Option<&'static str> {
        match self.target {
            Target::Process(k) | Target::Filament(k) => Some(k),
            Target::Job => None,
        }
    }
}

const fn number(min: f64, max: f64, unit: &'static str) -> SettingKind {
    SettingKind::Number {
        min,
        max,
        whole: false,
        unit,
    }
}

const fn whole(min: f64, max: f64, unit: &'static str) -> SettingKind {
    SettingKind::Number {
        min,
        max,
        whole: true,
        unit,
    }
}

const WALL_ORDERS: &[Choice] = &[
    ("innerOuter", "Inner walls first", "inner wall/outer wall"),
    ("outerInner", "Outer wall first", "outer wall/inner wall"),
    (
        "innerOuterInner",
        "Inner, outer, inner",
        "inner-outer-inner wall",
    ),
];
const WALL_GENERATORS: &[Choice] = &[
    ("classic", "Classic", "classic"),
    ("arachne", "Arachne", "arachne"),
];
const PATTERNS: &[Choice] = &[
    ("gyroid", "Gyroid", "gyroid"),
    ("crosshatch", "Cross hatch", "crosshatch"),
    ("grid", "Grid", "grid"),
    ("cubic", "Cubic", "cubic"),
    ("adaptiveCubic", "Adaptive cubic", "adaptivecubic"),
    ("lightning", "Lightning", "lightning"),
    ("honeycomb", "Honeycomb", "honeycomb"),
];
const SUPPORT_STYLES: &[Choice] = &[
    ("normal", "Normal", "normal(auto)"),
    ("tree", "Tree", "tree(auto)"),
    ("organic", "Organic tree", "tree(auto)"),
];
const BRIMS: &[Choice] = &[
    ("none", "No brim", "no_brim"),
    ("outer", "Outer brim", "outer_only"),
    ("ears", "Mouse ears", "brim_ears"),
    ("auto", "Automatic", "auto_brim"),
];
const SEAMS: &[Choice] = &[
    ("aligned", "Aligned", "aligned"),
    ("nearest", "Nearest", "nearest"),
    ("back", "Back", "back"),
    ("random", "Random", "random"),
];
const SCARVES: &[Choice] = &[
    ("none", "Off", "none"),
    ("external", "Outer walls", "external"),
    ("all", "All walls", "all"),
];
const IRONING: &[Choice] = &[
    ("none", "Off", "no ironing"),
    ("top", "All top surfaces", "top"),
    ("topmost", "Topmost surface", "topmost"),
];
const FUZZY: &[Choice] = &[
    ("none", "Off", "none"),
    ("external", "Outer walls", "external"),
    ("all", "Outer walls and holes", "all"),
];

const fn spec(
    key: SettingKey,
    group: SettingGroup,
    label: &'static str,
    kind: SettingKind,
    target: Target,
) -> SettingSpec {
    SettingSpec {
        key,
        group,
        label,
        kind,
        target,
    }
}

/// In the order of [`SettingKey`].
#[rustfmt::skip]
pub const SETTINGS: &[SettingSpec] = {
    use SettingGroup::*;
    use SettingKey as K;
    use SettingKind::{Bands, Choice, Toggle};
    use Target::*;
    &[
        // The nozzle sets the real top of both heights.
        spec(K::LayerHeight, Quality, "Layer height", number(0.04, 2.0, "mm"), Process("layer_height")),
        spec(K::AdaptiveLayers, Quality, "Variable layer height", Toggle, Job),
        spec(K::FirstLayerHeight, Quality, "First layer height", number(0.08, 2.0, "mm"), Process("initial_layer_print_height")),
        spec(K::Walls, Strength, "Walls", whole(1.0, 20.0, ""), Process("wall_loops")),
        spec(K::WallOrder, Strength, "Wall order", Choice(WALL_ORDERS), Process("wall_sequence")),
        spec(K::WallGenerator, Quality, "Wall generator", Choice(WALL_GENERATORS), Process("wall_generator")),
        spec(K::PreciseOuterWall, Quality, "Precise outer wall", Toggle, Process("precise_outer_wall")),
        spec(K::SmallAreaFlow, Quality, "Small-infill flow compensation", Toggle, Process("small_area_infill_flow_compensation")),
        spec(K::Infill, Strength, "Infill", number(0.0, 100.0, "%"), Process("sparse_infill_density")),
        spec(K::InfillPattern, Strength, "Infill pattern", Choice(PATTERNS), Process("sparse_infill_pattern")),
        spec(K::TopLayers, Strength, "Top layers", whole(0.0, 30.0, ""), Process("top_shell_layers")),
        spec(K::BottomLayers, Strength, "Bottom layers", whole(0.0, 30.0, ""), Process("bottom_shell_layers")),
        spec(K::Supports, Supports, "Supports", Toggle, Process("enable_support")),
        spec(K::SupportStyle, Supports, "Support style", Choice(SUPPORT_STYLES), Process("support_type")),
        spec(K::SupportAngle, Supports, "Support angle", whole(0.0, 90.0, "°"), Process("support_threshold_angle")),
        spec(K::SupportGap, Supports, "Support gap", number(0.0, 2.0, "mm"), Process("support_top_z_distance")),
        spec(K::SupportInterfaceLayers, Supports, "Support interface layers", whole(0.0, 10.0, ""), Process("support_interface_top_layers")),
        spec(K::SupportInterfaceSpacing, Supports, "Support interface spacing", number(0.0, 5.0, "mm"), Process("support_interface_spacing")),
        spec(K::SupportOnBuildPlateOnly, Supports, "Supports on build plate only", Toggle, Process("support_on_build_plate_only")),
        spec(K::BrimType, Supports, "Brim", Choice(BRIMS), Process("brim_type")),
        spec(K::BrimWidth, Supports, "Brim width", number(0.0, 50.0, "mm"), Process("brim_width")),
        spec(K::Seam, Surface, "Seam", Choice(SEAMS), Process("seam_position")),
        spec(K::ScarfSeam, Surface, "Scarf seam", Choice(SCARVES), Process("seam_slope_type")),
        spec(K::Ironing, Surface, "Ironing", Choice(IRONING), Process("ironing_type")),
        spec(K::FuzzySkin, Surface, "Fuzzy skin", Choice(FUZZY), Process("fuzzy_skin")),
        spec(K::ReduceCrossingWall, Surface, "Avoid crossing walls", Toggle, Process("reduce_crossing_wall")),
        spec(K::OverhangSlowdown, Speed, "Slow down for overhangs", Toggle, Process("enable_overhang_speed")),
        spec(K::OuterWallSpeed, Speed, "Outer wall speed", number(5.0, 600.0, "mm/s"), Process("outer_wall_speed")),
        spec(K::InnerWallSpeed, Speed, "Inner wall speed", number(5.0, 1000.0, "mm/s"), Process("inner_wall_speed")),
        // Engine mins differ (Orca/Creality ≥1, Bambu/Prusa ≥0); keep the shared floor at 0.
        spec(K::BridgeSpeed, Speed, "Bridge speed", number(0.0, 300.0, "mm/s"), Process("bridge_speed")),
        spec(K::BridgeFlow, Speed, "Bridge flow", number(0.0, 2.0, "×"), Process("bridge_flow")),
        spec(K::Retraction, Speed, "Retraction", number(0.0, 10.0, "mm"), Filament("filament_retraction_length")),
        spec(K::Wipe, Speed, "Wipe while retracting", Toggle, Filament("filament_wipe")),
        spec(K::ZHop, Speed, "Z hop", number(0.0, 5.0, "mm"), Filament("filament_z_hop")),
        spec(K::MaxFlow, Speed, "Maximum flow", number(0.5, 100.0, "mm³/s"), Filament("filament_max_volumetric_speed")),
        spec(K::MinPrintSpeed, Speed, "Minimum print speed", number(1.0, 100.0, "mm/s"), Filament("slow_down_min_speed")),
        spec(K::Calibration, Speed, "Calibrate before printing", Toggle, Job),
        spec(K::NozzleTemp, Temperature, "Nozzle temperature", whole(150.0, 350.0, "°C"), Filament("nozzle_temperature")),
        spec(K::BedTemp, Temperature, "Bed temperature", whole(0.0, 130.0, "°C"), Filament("hot_plate_temp")),
        spec(K::ChamberTemp, Temperature, "Chamber temperature", whole(0.0, 80.0, "°C"), Filament("chamber_temperature")),
        spec(K::PartFan, Temperature, "Part cooling fan", whole(0.0, 100.0, "%"), Filament("fan_max_speed")),
        spec(K::AuxFan, Temperature, "Auxiliary fan", whole(0.0, 100.0, "%"), Filament("additional_cooling_fan_speed")),
        spec(K::MinLayerTime, Temperature, "Minimum layer time", number(0.0, 120.0, "s"), Filament("slow_down_layer_time")),
        spec(K::BridgeFan, Temperature, "Bridge cooling fan", whole(0.0, 100.0, "%"), Filament("overhang_fan_speed")),
        spec(K::InternalBridgeFan, Temperature, "Internal bridge fan", whole(0.0, 100.0, "%"), Filament("internal_bridge_fan_speed")),
        spec(K::ElephantFoot, Fit, "Elephant foot compensation", number(0.0, 1.0, "mm"), Process("elefant_foot_compensation")),
        spec(K::XyHole, Fit, "Hole compensation", number(-1.0, 1.0, "mm"), Process("xy_hole_compensation")),
        spec(K::XyContour, Fit, "Contour compensation", number(-1.0, 1.0, "mm"), Process("xy_contour_compensation")),
        spec(K::FilamentFlowRatio, Fit, "Filament flow ratio", number(0.5, 1.5, "×"), Filament("filament_flow_ratio")),
        spec(K::FilamentShrink, Fit, "Measured XY size", number(50.0, 150.0, "%"), Filament("filament_shrink")),
        spec(K::FilamentShrinkageZ, Fit, "Measured Z size", number(50.0, 150.0, "%"), Filament("filament_shrinkage_compensation_z")),
        spec(K::FlushMultiplier, Multicolor, "Flush multiplier", number(0.1, 3.0, "×"), Process("flush_multiplier")),
        spec(K::FlushIntoInfill, Multicolor, "Flush into infill", Toggle, Process("flush_into_infill")),
        spec(K::FlushIntoSupport, Multicolor, "Flush into supports", Toggle, Process("flush_into_support")),
        spec(K::PrimeVolume, Multicolor, "Prime volume", number(0.0, 200.0, "mm³"), Process("prime_volume")),
        spec(K::ColorChanges, Multicolor, "Color changes by height", Bands, Job),
    ]
};

const MAX_COLOR_CHANGES: usize = 64;

impl SettingKey {
    pub(crate) fn measured_size(self) -> bool {
        matches!(self, Self::FilamentShrink | Self::FilamentShrinkageZ)
    }

    pub fn spec(self) -> &'static SettingSpec {
        &SETTINGS[self as usize]
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    /// Display unit for numeric settings, or empty string otherwise.
    pub fn unit(self) -> &'static str {
        match self.spec().kind {
            SettingKind::Number { unit, .. } => unit,
            _ => "",
        }
    }

    /// Settings locked from automatic AI review proposals (design edits).
    pub fn is_locked_for_ai(self) -> bool {
        matches!(self, Self::ColorChanges)
    }

    /// Whether the given slicer engine accepts this setting key at all.
    pub fn supported_by_engine(self, engine: super::super::engines::EngineId) -> bool {
        use super::engine_keys::{resolve, EngineKeySupport, EngineTarget};
        matches!(
            resolve(EngineTarget::pinned(engine), self, None),
            EngineKeySupport::Supported(_)
        )
    }

    /// Whether PrusaSlicer and CuraEngine get this value too (routed through `engine_keys`).
    pub fn carried_by_every_engine(self, value: &SettingValue) -> bool {
        use super::engine_keys::{engine_takes_target, EngineTarget};
        use crate::print3d::engines::EngineId;
        engine_takes_target(EngineTarget::pinned(EngineId::PrusaSlicer), self, value).is_ok()
            && engine_takes_target(EngineTarget::pinned(EngineId::CuraEngine), self, value).is_ok()
    }

    /// The name JSON uses, such as `layerHeight`.
    pub fn name(self) -> String {
        json!(self).as_str().unwrap_or_default().to_string()
    }

    /// The key a JSON name stands for.
    pub fn parse(name: &str) -> Result<Self, String> {
        serde_json::from_value(json!(name)).map_err(|_| format!("There is no setting {name:?}."))
    }

    /// Check a value against the table. `nozzle` caps the layer heights.
    pub fn check(self, value: &SettingValue, nozzle: f64) -> Result<(), String> {
        let spec = self.spec();
        let what = spec.label;
        match (spec.kind, value) {
            (
                SettingKind::Number {
                    min, max, whole, ..
                },
                SettingValue::Number(n),
            ) => {
                let max = match self {
                    Self::LayerHeight | Self::FirstLayerHeight => nozzle,
                    _ => max,
                };
                if !n.is_finite() || !(min..=max).contains(n) {
                    return Err(format!("{what} must be from {min} to {max}."));
                }
                if whole && n.fract() != 0.0 {
                    return Err(format!("{what} must be a whole number."));
                }
                Ok(())
            }
            (SettingKind::Toggle, SettingValue::Toggle(_)) => Ok(()),
            (SettingKind::Choice(choices), SettingValue::Choice(name)) => {
                if choices.iter().any(|(id, ..)| id == name) {
                    return Ok(());
                }
                let names: Vec<&str> = choices.iter().map(|(id, ..)| *id).collect();
                Err(format!("{what} must be one of {}.", names.join(", ")))
            }
            (SettingKind::Bands, SettingValue::Bands(bands)) => {
                if bands.len() > MAX_COLOR_CHANGES {
                    return Err(format!("{what} takes at most {MAX_COLOR_CHANGES} heights."));
                }
                let rising = bands.windows(2).all(|pair| pair[0].z < pair[1].z);
                if !rising || bands.iter().any(|b| !b.z.is_finite() || b.z <= 0.0) {
                    return Err(format!("{what} needs rising heights above 0 mm."));
                }
                Ok(())
            }
            (kind, _) => Err(format!("{what} must be {}.", kind.words())),
        }
    }

    /// The value in the words Print Lab shows, such as `0.16 mm`.
    pub fn show(self, value: &SettingValue) -> String {
        match (self.spec().kind, value) {
            (SettingKind::Number { unit, .. }, SettingValue::Number(n)) => match unit {
                "%" | "°" | "°C" | "×" | "" => format!("{n}{unit}"),
                _ => format!("{n} {unit}"),
            },
            (SettingKind::Choice(choices), SettingValue::Choice(name)) => choices
                .iter()
                .find(|(id, ..)| id == name)
                .map_or(name.as_str(), |(_, label, _)| label)
                .to_string(),
            (_, SettingValue::Toggle(on)) => if *on { "on" } else { "off" }.into(),
            (_, SettingValue::Bands(bands)) if bands.is_empty() => "none".into(),
            (_, SettingValue::Bands(bands)) => bands
                .iter()
                .map(|b| format!("filament {} from {} mm", b.filament, b.z))
                .collect::<Vec<_>>()
                .join(", "),
            (_, other) => json!(other).to_string(),
        }
    }
}

impl SettingKind {
    fn words(self) -> &'static str {
        match self {
            Self::Number { .. } => "a number",
            Self::Toggle => "true or false",
            Self::Choice(_) => "one of its named choices",
            Self::Bands => "a list of heights and filaments",
        }
    }

    /// What a value looks like, for the agent tool and the UI.
    pub fn describe(self) -> Value {
        match self {
            Self::Number {
                min,
                max,
                whole,
                unit,
            } => json!({"type": "number", "min": min, "max": max, "whole": whole, "unit": unit}),
            Self::Toggle => json!({"type": "toggle"}),
            Self::Choice(choices) => json!({
                "type": "choice",
                "choices": choices.iter().map(|(id, label, _)| json!({"value": id, "label": label})).collect::<Vec<_>>(),
            }),
            Self::Bands => json!({"type": "bands"}),
        }
    }
}

/// The whole table as data, one entry per group.
pub fn catalog() -> Value {
    let groups = SettingGroup::ALL.map(|group| {
        let settings: Vec<Value> = SETTINGS
            .iter()
            .filter(|s| s.group == group)
            .map(|s| json!({"key": s.key, "label": s.label, "kind": s.kind.describe()}))
            .collect();
        json!({"group": group, "label": group.label(), "settings": settings})
    });
    json!(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_follows_the_keys_and_fills_all_eight_groups() {
        for (n, spec) in SETTINGS.iter().enumerate() {
            assert_eq!(spec.key as usize, n, "{}", spec.label);
            assert_eq!(SettingKey::parse(&spec.key.name()), Ok(spec.key));
        }
        let catalog = catalog();
        let labels: Vec<&str> = catalog
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["label"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Quality & Layers",
                "Strength & Infill",
                "Supports & Bed Adhesion",
                "Surface & Seams",
                "Speed & Anti-Stringing",
                "Temperatures & Cooling",
                "Dimensional Fit",
                "Multicolor & Waste",
            ]
        );
        assert_eq!(catalog[6]["settings"][0]["key"], "elephantFoot");
        assert_eq!(
            SettingKey::parse("sandpaper").unwrap_err(),
            "There is no setting \"sandpaper\"."
        );
    }

    #[test]
    fn values_are_checked_and_worded() {
        let check =
            |key: SettingKey, value: Value| key.check(&serde_json::from_value(value).unwrap(), 0.4);
        assert_eq!(check(SettingKey::Walls, json!(6)), Ok(()));
        for (key, value, why) in [
            (
                SettingKey::Walls,
                json!(2.5),
                "Walls must be a whole number.",
            ),
            (
                SettingKey::LayerHeight,
                json!(0.6),
                "Layer height must be from 0.04 to 0.4.",
            ),
            (
                SettingKey::Seam,
                json!("left"),
                "Seam must be one of aligned, nearest, back, random.",
            ),
            (
                SettingKey::Supports,
                json!("yes"),
                "Supports must be true or false.",
            ),
            (
                SettingKey::ColorChanges,
                json!([{"z": 4, "filament": 2}, {"z": 2, "filament": 1}]),
                "Color changes by height needs rising heights above 0 mm.",
            ),
        ] {
            assert_eq!(check(key, value).unwrap_err(), why);
        }
        assert_eq!(SettingKey::LayerHeight.show(&0.16.into()), "0.16 mm");
        assert_eq!(
            SettingKey::WallOrder.show(&"outerInner".into()),
            "Outer wall first"
        );
        let bands = SettingValue::Bands(vec![ColorChange {
            z: 3.0,
            filament: 2,
        }]);
        assert_eq!(
            SettingKey::ColorChanges.show(&bands),
            "filament 2 from 3 mm"
        );
    }
}
