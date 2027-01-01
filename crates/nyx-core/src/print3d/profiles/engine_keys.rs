//! Single engine- and version-aware slicer key map.
//!
//! Routes `profiles/settings.rs`, `profiles/overrides.rs`, `engine_takes()`,
//! and the AI review whitelist through one table. Serialized keys are real
//! per-engine keys, and unsupported settings are skipped with a diagnostic
//! rather than silently written under another slicer's name.

use super::settings::{SettingKey, SettingValue, Target};
use crate::print3d::engines::{engine, install, EngineId};

/// Parsed semantic version for gating engine-specific setting keys and defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EngineVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl EngineVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse a version tag or string such as `"v2.5.4"`, `"v02.09.02.65"`, `"version_2.9.8"`, or `"5.14.1"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let cleaned = install::parse_version(raw).unwrap_or_else(|| {
            raw.trim()
                .trim_start_matches("version_")
                .trim_start_matches('v')
                .to_string()
        });
        let mut parts = cleaned.split('.').filter_map(|p| p.parse::<u32>().ok());
        let major = parts.next()?;
        let minor = parts.next().unwrap_or(0);
        let patch = parts.next().unwrap_or(0);
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// The pinned version of an engine from [`crate::print3d::engines::ENGINES`].
    pub fn pinned(id: EngineId) -> Self {
        Self::parse(engine(id).tag).unwrap_or(Self::new(0, 0, 0))
    }
}

impl std::fmt::Display for EngineVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// An engine paired with a concrete version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineTarget {
    pub engine: EngineId,
    pub version: EngineVersion,
}

impl EngineTarget {
    pub const fn new(engine: EngineId, version: EngineVersion) -> Self {
        Self { engine, version }
    }

    /// The pinned version target for an engine.
    pub fn pinned(id: EngineId) -> Self {
        Self {
            engine: id,
            version: EngineVersion::pinned(id),
        }
    }
}

/// Where a serialized slicer key lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope {
    Process,
    Filament,
    Job,
}

/// The default JSON shape used when a preset omits the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueShape {
    ScalarString,
    ListString,
    NativeNumber,
    NativeBool,
}

/// How an internal [`SettingValue`] is transformed before writing to a target engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueTransform {
    /// Default representation for the setting kind.
    Standard,
    ShrinkageAmount,
    InverseMeasuredSize,
    /// Round to whole seconds/integers (e.g. Bambu/Prusa min layer time).
    WholeInt,
    /// Append `%` suffix (e.g. Orca/Bambu/Creality infill density).
    PercentSuffix,
    /// Multiply a ratio (such as `1.0`) by 100 for engines that expect percent (Cura).
    RatioToPercent,
    /// Emit `"true"` / `"false"` (or native bool where shaped as `NativeBool`).
    BoolWord,
    /// Map build-plate-only bool to Cura `support_type` (`"buildplate"` / `"everywhere"`).
    CuraSupportPlacement,
    /// Map scarf seam choice to PrusaSlicer `scarf_seam_placement`.
    PrusaScarfPlacement,
}

/// Resolved binding for a single [`SettingKey`] on one [`EngineTarget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    pub scope: KeyScope,
    /// One or more serialized keys written on the target profile.
    pub keys: &'static [&'static str],
    pub default_shape: ValueShape,
    pub transform: ValueTransform,
    /// Companion keys that must be emitted alongside this setting.
    pub companions: &'static [(&'static str, &'static str)],
}

/// Result of looking up a [`SettingKey`] for an [`EngineTarget`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineKeySupport {
    Supported(KeyBinding),
    Unsupported { reason: String },
}

/// Keys that must never appear in OrcaSlicer, Bambu Studio, or Creality-format output.
pub const FORBIDDEN_BAMBU_FAMILY_KEYS: &[&str] = &[
    "small_area_flow_compensation",
    "avoid_crossing_walls",
    "min_layer_time",
    "bridge_fan_speed",
];

/// Keys that exist in OrcaSlicer / Creality-format profiles but not Bambu Studio.
pub const BAMBU_UNSUPPORTED_KEYS: &[&str] = &[
    "small_area_infill_flow_compensation",
    "small_area_infill_flow_compensation_model",
    "internal_bridge_fan_speed",
    "filament_shrinkage_compensation_z",
    "scarf_overhang_threshold",
    "scarf_joint_speed",
    "scarf_joint_flow_ratio",
];

/// Keys Print Lab may write for Orca that Creality Print 8.0's vendor bundle
/// does not define. Sanitize strips them (and renames `flush_multiplier`).
pub const CREALITY_UNSUPPORTED_KEYS: &[&str] = &[
    "adaptive_pressure_advance",
    "internal_bridge_fan_speed",
    "flush_multiplier",
];

/// Bambu-family scarf seam defaults, which differ between Bambu Studio and Orca/Creality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScarfDefaults {
    pub conditional: bool,
    pub inner_walls: bool,
    pub start_height: &'static str,
    pub min_length: &'static str,
    pub override_filament_scarf_seam_setting: bool,
}

/// Default scarf seam parameters for a Bambu-family target engine.
pub fn scarf_defaults(target: EngineTarget) -> ScarfDefaults {
    match target.engine {
        EngineId::BambuStudio => ScarfDefaults {
            conditional: true,
            inner_walls: true,
            start_height: "10%",
            min_length: "10",
            override_filament_scarf_seam_setting: false,
        },
        EngineId::OrcaSlicer | EngineId::CrealityPrint => ScarfDefaults {
            conditional: false,
            inner_walls: false,
            start_height: "0",
            min_length: "20",
            override_filament_scarf_seam_setting: false,
        },
        EngineId::PrusaSlicer | EngineId::CuraEngine => ScarfDefaults {
            conditional: false,
            inner_walls: false,
            start_height: "0",
            min_length: "0",
            override_filament_scarf_seam_setting: false,
        },
    }
}

/// Default `precise_outer_wall` value when a preset omits the key.
/// Returns `None` for engines that do not support `precise_outer_wall`.
pub fn default_precise_outer_wall(target: EngineTarget) -> Option<bool> {
    match target.engine {
        EngineId::OrcaSlicer => Some(target.version >= EngineVersion::new(2, 3, 1)),
        EngineId::BambuStudio | EngineId::CrealityPrint => Some(false),
        EngineId::PrusaSlicer | EngineId::CuraEngine => None,
    }
}

/// Convert an Arachne percentage width (Orca/Bambu/Creality convention) to mm (Cura convention).
pub fn arachne_percent_to_mm(percent: f64, nozzle_mm: f64) -> f64 {
    ((percent / 100.0) * nozzle_mm * 1000.0).round() / 1000.0
}

/// Resolve an auxiliary profile key outside [`SettingKey`] (for version-gated scarf & Arachne checks).
pub fn resolve_extra_key(target: EngineTarget, key: &str) -> Result<&'static str, String> {
    let name = engine(target.engine).name;
    let ver = target.version;
    match key {
        "seam_slope_start_height" | "seam_slope_min_length" => match target.engine {
            EngineId::BambuStudio if ver < EngineVersion::new(2, 2, 0) => Err(format!(
                "{name} {ver} doesn't support {key} (available from 2.2.0)."
            )),
            EngineId::BambuStudio | EngineId::OrcaSlicer | EngineId::CrealityPrint => match key {
                "seam_slope_start_height" => Ok("seam_slope_start_height"),
                _ => Ok("seam_slope_min_length"),
            },
            EngineId::PrusaSlicer | EngineId::CuraEngine => {
                Err(format!("{name} doesn't use {key}."))
            }
        },
        "scarf_overhang_threshold" | "scarf_joint_speed" | "scarf_joint_flow_ratio" => {
            match target.engine {
                EngineId::OrcaSlicer | EngineId::CrealityPrint => match key {
                    "scarf_overhang_threshold" => Ok("scarf_overhang_threshold"),
                    "scarf_joint_speed" => Ok("scarf_joint_speed"),
                    _ => Ok("scarf_joint_flow_ratio"),
                },
                EngineId::BambuStudio | EngineId::PrusaSlicer | EngineId::CuraEngine => {
                    Err(format!("{name} doesn't support {key}."))
                }
            }
        }
        "min_bead_width"
        | "wall_transition_length"
        | "wall_transition_filter_deviation"
        | "min_feature_size" => match target.engine {
            EngineId::CuraEngine => match key {
                "min_bead_width" => Ok("min_bead_width"),
                "wall_transition_length" => Ok("wall_transition_length"),
                "wall_transition_filter_deviation" => Ok("wall_transition_filter_deviation"),
                _ => Ok("min_feature_size"),
            },
            EngineId::OrcaSlicer | EngineId::CrealityPrint | EngineId::BambuStudio => match key {
                "min_bead_width" => Ok("min_bead_width"),
                "wall_transition_length" => Ok("wall_transition_length"),
                "wall_transition_filter_deviation" => Ok("wall_transition_filter_deviation"),
                _ => Ok("min_feature_size"),
            },
            EngineId::PrusaSlicer => Err(format!("{name} doesn't support Cura/Orca key {key}.")),
        },
        _ => Err(format!("No mapping for auxiliary key {key} on {name}.")),
    }
}

fn unsupported(target: EngineTarget, key: SettingKey, detail: &str) -> EngineKeySupport {
    let name = engine(target.engine).name;
    let suffix = if detail.is_empty() {
        String::new()
    } else {
        format!(" {detail}")
    };
    EngineKeySupport::Unsupported {
        reason: format!(
            "Skipped {} on {name} {}: not supported.{suffix}",
            key.label(),
            target.version
        ),
    }
}

const fn binding(
    scope: KeyScope,
    keys: &'static [&'static str],
    default_shape: ValueShape,
    transform: ValueTransform,
    companions: &'static [(&'static str, &'static str)],
) -> EngineKeySupport {
    EngineKeySupport::Supported(KeyBinding {
        scope,
        keys,
        default_shape,
        transform,
        companions,
    })
}

fn default_bambu_family(target: EngineTarget, key: SettingKey) -> EngineKeySupport {
    let ver = target.version;
    let spec = key.spec();
    let (scope, profile_key) = match spec.target {
        Target::Process(k) => (KeyScope::Process, k),
        Target::Filament(k) => (KeyScope::Filament, k),
        Target::Job => {
            return binding(
                KeyScope::Job,
                &[],
                ValueShape::ScalarString,
                ValueTransform::Standard,
                &[],
            );
        }
    };

    match key {
        SettingKey::SmallAreaFlow => {
            if target.engine == EngineId::BambuStudio {
                return unsupported(
                    target,
                    key,
                    "Bambu Studio lacks small-area infill flow compensation.",
                );
            }
            binding(
                KeyScope::Process,
                &["small_area_infill_flow_compensation"],
                ValueShape::ScalarString,
                ValueTransform::Standard,
                &[(
                    "small_area_infill_flow_compensation_model",
                    "0,0;\n0.2,0.4444;\n0.4,0.6145;\n0.6,0.7059;\n0.8,0.7619;\n1.5,0.8571;\n2,0.8889;\n3,0.9231;\n5,0.9520;\n10,1",
                )],
            )
        }
        SettingKey::InternalBridgeFan => {
            if target.engine == EngineId::BambuStudio {
                return unsupported(target, key, "Bambu Studio lacks internal bridge fan.");
            }
            if target.engine == EngineId::CrealityPrint {
                return unsupported(
                    target,
                    key,
                    "Creality Print 8 has no internal_bridge_fan_speed key.",
                );
            }
            if target.engine == EngineId::OrcaSlicer && ver < EngineVersion::new(2, 3, 0) {
                return unsupported(target, key, "Added in OrcaSlicer 2.3.0.");
            }
            binding(
                KeyScope::Filament,
                &["internal_bridge_fan_speed"],
                ValueShape::ListString,
                ValueTransform::Standard,
                &[],
            )
        }
        SettingKey::FlushMultiplier => {
            // Creality Print 8 renamed the process flush multiplier.
            let keys: &[&str] = if target.engine == EngineId::CrealityPrint {
                &["default_flush_multiplier"]
            } else {
                &["flush_multiplier"]
            };
            binding(
                KeyScope::Process,
                keys,
                ValueShape::ScalarString,
                ValueTransform::Standard,
                &[],
            )
        }
        SettingKey::FilamentShrinkageZ => {
            if target.engine == EngineId::BambuStudio {
                return unsupported(target, key, "Bambu Studio lacks Z shrinkage compensation.");
            }
            binding(
                KeyScope::Filament,
                &["filament_shrinkage_compensation_z"],
                ValueShape::ListString,
                ValueTransform::Standard,
                &[],
            )
        }
        SettingKey::ScarfSeam => {
            if target.engine == EngineId::BambuStudio && ver < EngineVersion::new(2, 2, 0) {
                return unsupported(
                    target,
                    key,
                    "Bambu Studio 02.00/02.01 omit scarf seam keys; available from 02.02.",
                );
            }
            binding(
                KeyScope::Process,
                &["seam_slope_type"],
                ValueShape::ScalarString,
                ValueTransform::Standard,
                &[],
            )
        }
        SettingKey::BridgeSpeed => {
            let list = match target.engine {
                EngineId::OrcaSlicer => ver >= EngineVersion::new(2, 5, 0),
                EngineId::BambuStudio => ver >= EngineVersion::new(2, 0, 0),
                EngineId::CrealityPrint => ver >= EngineVersion::new(7, 3, 3),
                _ => false,
            };
            binding(
                KeyScope::Process,
                &["bridge_speed"],
                if list {
                    ValueShape::ListString
                } else {
                    ValueShape::ScalarString
                },
                ValueTransform::Standard,
                &[],
            )
        }
        SettingKey::BridgeFan => binding(
            KeyScope::Filament,
            &["overhang_fan_speed"],
            ValueShape::ListString,
            ValueTransform::Standard,
            &[("enable_overhang_bridge_fan", "1")],
        ),
        SettingKey::MinLayerTime => binding(
            KeyScope::Filament,
            &["slow_down_layer_time"],
            ValueShape::ListString,
            if target.engine == EngineId::BambuStudio {
                ValueTransform::WholeInt
            } else {
                ValueTransform::Standard
            },
            &[],
        ),
        SettingKey::MinPrintSpeed => binding(
            KeyScope::Filament,
            &["slow_down_min_speed"],
            ValueShape::ListString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::FilamentFlowRatio => binding(
            KeyScope::Filament,
            &["filament_flow_ratio"],
            ValueShape::ListString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Infill => binding(
            KeyScope::Process,
            &["sparse_infill_density"],
            ValueShape::ScalarString,
            ValueTransform::PercentSuffix,
            &[],
        ),
        _ => {
            let keys = key_slice(profile_key);
            let shape = match scope {
                KeyScope::Filament => ValueShape::ListString,
                KeyScope::Process | KeyScope::Job => ValueShape::ScalarString,
            };
            binding(scope, keys, shape, ValueTransform::Standard, &[])
        }
    }
}

fn prusa_binding(target: EngineTarget, key: SettingKey) -> EngineKeySupport {
    match key {
        SettingKey::LayerHeight => binding(
            KeyScope::Process,
            &["layer_height"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::FirstLayerHeight => binding(
            KeyScope::Process,
            &["first_layer_height"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Walls => binding(
            KeyScope::Process,
            &["perimeters"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::WallGenerator => binding(
            KeyScope::Process,
            &["perimeter_generator"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Infill => binding(
            KeyScope::Process,
            &["fill_density"],
            ValueShape::ScalarString,
            ValueTransform::PercentSuffix,
            &[],
        ),
        SettingKey::InfillPattern => binding(
            KeyScope::Process,
            &["fill_pattern"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::TopLayers => binding(
            KeyScope::Process,
            &["top_solid_layers"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BottomLayers => binding(
            KeyScope::Process,
            &["bottom_solid_layers"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Supports => binding(
            KeyScope::Process,
            &["support_material"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportStyle => binding(
            KeyScope::Process,
            &["support_material_style"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportAngle => binding(
            KeyScope::Process,
            &["support_material_threshold"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportGap => binding(
            KeyScope::Process,
            &["support_material_contact_distance"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportInterfaceLayers => binding(
            KeyScope::Process,
            &["support_material_interface_layers"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportInterfaceSpacing => binding(
            KeyScope::Process,
            &["support_material_interface_spacing"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportOnBuildPlateOnly => binding(
            KeyScope::Process,
            &["support_material_buildplate_only"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BrimType => binding(
            KeyScope::Process,
            &["brim_type"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BrimWidth => binding(
            KeyScope::Process,
            &["brim_width"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Seam => binding(
            KeyScope::Process,
            &["seam_position"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::ScarfSeam => {
            if target.version < EngineVersion::new(2, 9, 0) {
                unsupported(target, key, "PrusaSlicer added scarf seam keys in 2.9.0.")
            } else {
                binding(
                    KeyScope::Process,
                    &["scarf_seam_placement"],
                    ValueShape::ScalarString,
                    ValueTransform::PrusaScarfPlacement,
                    &[],
                )
            }
        }
        SettingKey::ReduceCrossingWall => binding(
            KeyScope::Process,
            &["avoid_crossing_perimeters"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::OuterWallSpeed => binding(
            KeyScope::Process,
            &["external_perimeter_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::InnerWallSpeed => binding(
            KeyScope::Process,
            &["perimeter_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BridgeSpeed => binding(
            KeyScope::Process,
            &["bridge_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BridgeFlow => binding(
            KeyScope::Process,
            &["bridge_flow_ratio"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Retraction => binding(
            KeyScope::Filament,
            &["retract_length"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::ZHop => binding(
            KeyScope::Filament,
            &["retract_lift"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MaxFlow => binding(
            KeyScope::Filament,
            &["filament_max_volumetric_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MinPrintSpeed => binding(
            KeyScope::Filament,
            &["min_print_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MinLayerTime => binding(
            KeyScope::Filament,
            &["slowdown_below_layer_time"],
            ValueShape::ScalarString,
            ValueTransform::WholeInt,
            &[],
        ),
        SettingKey::Calibration => binding(
            KeyScope::Job,
            &[],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::NozzleTemp => binding(
            KeyScope::Filament,
            &["temperature"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BedTemp => binding(
            KeyScope::Filament,
            &["bed_temperature"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::PartFan => binding(
            KeyScope::Filament,
            &["max_fan_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BridgeFan => binding(
            KeyScope::Filament,
            &["bridge_fan_speed"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::ElephantFoot => binding(
            KeyScope::Process,
            &["elefant_foot_compensation"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::FilamentFlowRatio => binding(
            KeyScope::Filament,
            &["extrusion_multiplier"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::PreciseOuterWall => {
            unsupported(target, key, "PrusaSlicer lacks precise_outer_wall.")
        }
        SettingKey::SmallAreaFlow => unsupported(
            target,
            key,
            "PrusaSlicer lacks small-area flow compensation.",
        ),
        SettingKey::InternalBridgeFan => {
            unsupported(target, key, "PrusaSlicer lacks internal bridge fan speed.")
        }
        SettingKey::FilamentShrinkageZ => {
            unsupported(target, key, "PrusaSlicer lacks Z shrinkage compensation.")
        }
        _ => unsupported(
            target,
            key,
            "Choose OrcaSlicer, Creality Print, or Bambu Studio in Settings to use it.",
        ),
    }
}

fn cura_binding(target: EngineTarget, key: SettingKey) -> EngineKeySupport {
    match key {
        SettingKey::LayerHeight => binding(
            KeyScope::Process,
            &["layer_height"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::FirstLayerHeight => binding(
            KeyScope::Process,
            &["layer_height_0"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Walls => binding(
            KeyScope::Process,
            &["wall_line_count"],
            ValueShape::NativeNumber,
            ValueTransform::WholeInt,
            &[],
        ),
        SettingKey::Infill => binding(
            KeyScope::Process,
            &["infill_sparse_density"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::InfillPattern => binding(
            KeyScope::Process,
            &["infill_pattern"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::TopLayers => binding(
            KeyScope::Process,
            &["top_layers"],
            ValueShape::NativeNumber,
            ValueTransform::WholeInt,
            &[],
        ),
        SettingKey::BottomLayers => binding(
            KeyScope::Process,
            &["bottom_layers"],
            ValueShape::NativeNumber,
            ValueTransform::WholeInt,
            &[],
        ),
        SettingKey::Supports => binding(
            KeyScope::Process,
            &["support_enable"],
            ValueShape::NativeBool,
            ValueTransform::BoolWord,
            &[],
        ),
        SettingKey::SupportStyle => binding(
            KeyScope::Process,
            &["support_structure"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportAngle => binding(
            KeyScope::Process,
            &["support_angle"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportGap => binding(
            KeyScope::Process,
            &["support_z_distance"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportInterfaceLayers => binding(
            KeyScope::Process,
            &["support_interface_enable"],
            ValueShape::NativeBool,
            ValueTransform::BoolWord,
            &[],
        ),
        SettingKey::SupportInterfaceSpacing => binding(
            KeyScope::Process,
            &["support_interface_density"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::SupportOnBuildPlateOnly => binding(
            KeyScope::Process,
            &["support_type"],
            ValueShape::ScalarString,
            ValueTransform::CuraSupportPlacement,
            &[],
        ),
        SettingKey::BrimType => binding(
            KeyScope::Process,
            &["adhesion_type"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BrimWidth => binding(
            KeyScope::Process,
            &["brim_width"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Seam => binding(
            KeyScope::Process,
            &["z_seam_type"],
            ValueShape::ScalarString,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::OuterWallSpeed => binding(
            KeyScope::Process,
            &["speed_wall_0"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::InnerWallSpeed => binding(
            KeyScope::Process,
            &["speed_wall_x"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BridgeSpeed => binding(
            KeyScope::Process,
            &["bridge_skin_speed", "bridge_wall_speed"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[("bridge_settings_enabled", "true")],
        ),
        SettingKey::BridgeFlow => binding(
            KeyScope::Process,
            &["bridge_skin_material_flow", "bridge_wall_material_flow"],
            ValueShape::NativeNumber,
            ValueTransform::RatioToPercent,
            &[("bridge_settings_enabled", "true")],
        ),
        SettingKey::Retraction => binding(
            KeyScope::Filament,
            &["retraction_amount"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::ZHop => binding(
            KeyScope::Filament,
            &["retraction_hop"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MaxFlow => binding(
            KeyScope::Filament,
            &["material_flow"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MinPrintSpeed => binding(
            KeyScope::Filament,
            &["cool_min_speed"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::MinLayerTime => binding(
            KeyScope::Filament,
            &["cool_min_layer_time"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::Calibration => binding(
            KeyScope::Job,
            &[],
            ValueShape::NativeBool,
            ValueTransform::BoolWord,
            &[],
        ),
        SettingKey::NozzleTemp => binding(
            KeyScope::Filament,
            &["material_print_temperature"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BedTemp => binding(
            KeyScope::Filament,
            &["material_bed_temperature"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::PartFan => binding(
            KeyScope::Filament,
            &["cool_fan_speed_max"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::BridgeFan => binding(
            KeyScope::Filament,
            &["bridge_fan_speed"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[("bridge_settings_enabled", "true")],
        ),
        SettingKey::ElephantFoot => binding(
            KeyScope::Process,
            &["xy_offset_layer_0"],
            ValueShape::NativeNumber,
            ValueTransform::Standard,
            &[],
        ),
        SettingKey::FilamentFlowRatio => binding(
            KeyScope::Filament,
            &["material_flow"],
            ValueShape::NativeNumber,
            ValueTransform::RatioToPercent,
            &[],
        ),
        SettingKey::WallGenerator => {
            unsupported(target, key, "Arachne is always on in Cura 5.14.1.")
        }
        SettingKey::PreciseOuterWall => unsupported(target, key, "Cura lacks precise_outer_wall."),
        SettingKey::SmallAreaFlow => {
            unsupported(target, key, "Cura lacks small-area flow compensation.")
        }
        SettingKey::ReduceCrossingWall => unsupported(
            target,
            key,
            "Cura's travel_avoid_other_parts avoids other parts, not walls.",
        ),
        SettingKey::ScarfSeam => unsupported(target, key, "Cura lacks scarf seams."),
        SettingKey::InternalBridgeFan => {
            unsupported(target, key, "Cura lacks internal bridge fan speed.")
        }
        SettingKey::FilamentShrinkageZ => {
            unsupported(target, key, "Cura lacks Z shrinkage compensation.")
        }
        _ => unsupported(
            target,
            key,
            "Choose OrcaSlicer, Creality Print, or Bambu Studio in Settings to use it.",
        ),
    }
}

/// Look up whether and how `key` (optionally with `value`) maps onto `target`.
pub fn resolve(
    target: EngineTarget,
    key: SettingKey,
    value: Option<&SettingValue>,
) -> EngineKeySupport {
    if key.measured_size() {
        if let Some(measured) = value.and_then(SettingValue::number) {
            if let Err(reason) = shrinkage(target.engine, measured) {
                return EngineKeySupport::Unsupported { reason };
            }
        }
        let keys: &'static [&'static str] = match (target.engine, key) {
            (EngineId::BambuStudio, SettingKey::FilamentShrinkageZ) => {
                return unsupported(target, key, "Bambu Studio lacks Z shrinkage compensation.")
            }
            (EngineId::PrusaSlicer, SettingKey::FilamentShrink) => {
                &["filament_shrinkage_compensation_xy"]
            }
            (EngineId::PrusaSlicer, _) => &["filament_shrinkage_compensation_z"],
            (EngineId::CuraEngine, SettingKey::FilamentShrink) => {
                &["material_shrinkage_percentage_xy"]
            }
            (EngineId::CuraEngine, _) => &["material_shrinkage_percentage_z"],
            (_, SettingKey::FilamentShrink) => &["filament_shrink"],
            _ => &["filament_shrinkage_compensation_z"],
        };
        let (shape, transform) = match target.engine {
            EngineId::CuraEngine => (
                ValueShape::NativeNumber,
                ValueTransform::InverseMeasuredSize,
            ),
            EngineId::PrusaSlicer => (ValueShape::ScalarString, ValueTransform::ShrinkageAmount),
            _ => (ValueShape::ListString, ValueTransform::PercentSuffix),
        };
        return binding(KeyScope::Filament, keys, shape, transform, &[]);
    }
    // Prusa and Cura only support no_brim / outer_only here.
    if key == SettingKey::BrimType
        && matches!(target.engine, EngineId::PrusaSlicer | EngineId::CuraEngine)
        && matches!(value.and_then(SettingValue::choice), Some("ears" | "auto"))
    {
        return unsupported(
            target,
            key,
            "Mouse ears and auto brim aren't mapped for this engine.",
        );
    }
    match target.engine {
        EngineId::OrcaSlicer | EngineId::CrealityPrint | EngineId::BambuStudio => {
            default_bambu_family(target, key)
        }
        EngineId::PrusaSlicer => prusa_binding(target, key),
        EngineId::CuraEngine => cura_binding(target, key),
    }
}

/// Returns `Ok(())` when `value` is a harmless "off/none/empty" choice or supported by `target`.
pub fn engine_takes_target(
    target: EngineTarget,
    key: SettingKey,
    value: &SettingValue,
) -> Result<(), String> {
    let leaves_out = matches!(value, SettingValue::Toggle(false))
        || matches!(value, SettingValue::Bands(bands) if bands.is_empty())
        || value.choice() == Some("none");
    match resolve(target, key, Some(value)) {
        EngineKeySupport::Supported(_) => Ok(()),
        EngineKeySupport::Unsupported { .. } if leaves_out => Ok(()),
        EngineKeySupport::Unsupported { reason } => Err(reason),
    }
}

/// The AI review whitelist of [`SettingKey`]s supported on `target`.
pub fn allowed_keys(target: EngineTarget) -> Vec<SettingKey> {
    super::SETTINGS
        .iter()
        .filter(|spec| {
            matches!(
                resolve(target, spec.key, None),
                EngineKeySupport::Supported(_)
            )
        })
        .map(|spec| spec.key)
        .collect()
}

/// Convert a static profile key into a single-element slice without allocation.
fn key_slice(name: &'static str) -> &'static [&'static str] {
    match name {
        "layer_height" => &["layer_height"],
        "initial_layer_print_height" => &["initial_layer_print_height"],
        "wall_loops" => &["wall_loops"],
        "wall_sequence" => &["wall_sequence"],
        "wall_generator" => &["wall_generator"],
        "precise_outer_wall" => &["precise_outer_wall"],
        "small_area_infill_flow_compensation" => &["small_area_infill_flow_compensation"],
        "sparse_infill_density" => &["sparse_infill_density"],
        "sparse_infill_pattern" => &["sparse_infill_pattern"],
        "top_shell_layers" => &["top_shell_layers"],
        "bottom_shell_layers" => &["bottom_shell_layers"],
        "enable_support" => &["enable_support"],
        "support_type" => &["support_type"],
        "support_threshold_angle" => &["support_threshold_angle"],
        "support_top_z_distance" => &["support_top_z_distance"],
        "support_interface_top_layers" => &["support_interface_top_layers"],
        "support_interface_spacing" => &["support_interface_spacing"],
        "support_on_build_plate_only" => &["support_on_build_plate_only"],
        "brim_type" => &["brim_type"],
        "brim_width" => &["brim_width"],
        "seam_position" => &["seam_position"],
        "seam_slope_type" => &["seam_slope_type"],
        "ironing_type" => &["ironing_type"],
        "fuzzy_skin" => &["fuzzy_skin"],
        "reduce_crossing_wall" => &["reduce_crossing_wall"],
        "enable_overhang_speed" => &["enable_overhang_speed"],
        "outer_wall_speed" => &["outer_wall_speed"],
        "inner_wall_speed" => &["inner_wall_speed"],
        "bridge_speed" => &["bridge_speed"],
        "bridge_flow" => &["bridge_flow"],
        "filament_retraction_length" => &["filament_retraction_length"],
        "filament_wipe" => &["filament_wipe"],
        "filament_z_hop" => &["filament_z_hop"],
        "filament_max_volumetric_speed" => &["filament_max_volumetric_speed"],
        "slow_down_min_speed" => &["slow_down_min_speed"],
        "nozzle_temperature" => &["nozzle_temperature"],
        "hot_plate_temp" => &["hot_plate_temp"],
        "chamber_temperature" => &["chamber_temperature"],
        "fan_max_speed" => &["fan_max_speed"],
        "additional_cooling_fan_speed" => &["additional_cooling_fan_speed"],
        "slow_down_layer_time" => &["slow_down_layer_time"],
        "overhang_fan_speed" => &["overhang_fan_speed"],
        "internal_bridge_fan_speed" => &["internal_bridge_fan_speed"],
        "elefant_foot_compensation" => &["elefant_foot_compensation"],
        "xy_hole_compensation" => &["xy_hole_compensation"],
        "xy_contour_compensation" => &["xy_contour_compensation"],
        "filament_flow_ratio" => &["filament_flow_ratio"],
        "filament_shrinkage_compensation_z" => &["filament_shrinkage_compensation_z"],
        "flush_multiplier" => &["flush_multiplier"],
        "flush_into_infill" => &["flush_into_infill"],
        "flush_into_support" => &["flush_into_support"],
        "prime_volume" => &["prime_volume"],
        _ => &[],
    }
}

pub(crate) fn shrinkage(id: EngineId, measured: f64) -> Result<f64, String> {
    if !(50.0..=150.0).contains(&measured) {
        return Err(format!("Measured size {measured}% is outside 50–150%."));
    }
    match id {
        EngineId::PrusaSlicer => {
            let compensation = 100.0 - measured;
            if !(-10.0..=10.0).contains(&compensation) {
                return Err(format!("Measured size {measured}% needs compensation outside PrusaSlicer's −10% to 10% range."));
            }
            Ok(compensation)
        }
        // Cura uses a scale factor in percent, with 100 meaning no scaling.
        EngineId::CuraEngine => Ok(10000.0 / measured),
        _ => Ok(measured),
    }
}

pub(crate) fn unsupported_json(id: EngineId, name: &str) -> bool {
    FORBIDDEN_BAMBU_FAMILY_KEYS.contains(&name)
        || (id == EngineId::BambuStudio && BAMBU_UNSUPPORTED_KEYS.contains(&name))
        || (id == EngineId::CrealityPrint && CREALITY_UNSUPPORTED_KEYS.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orca(major: u32, minor: u32, patch: u32) -> EngineTarget {
        EngineTarget::new(
            EngineId::OrcaSlicer,
            EngineVersion::new(major, minor, patch),
        )
    }
    fn bambu(major: u32, minor: u32, patch: u32) -> EngineTarget {
        EngineTarget::new(
            EngineId::BambuStudio,
            EngineVersion::new(major, minor, patch),
        )
    }
    fn creality(major: u32, minor: u32, patch: u32) -> EngineTarget {
        EngineTarget::new(
            EngineId::CrealityPrint,
            EngineVersion::new(major, minor, patch),
        )
    }
    fn prusa(major: u32, minor: u32, patch: u32) -> EngineTarget {
        EngineTarget::new(
            EngineId::PrusaSlicer,
            EngineVersion::new(major, minor, patch),
        )
    }
    fn cura(major: u32, minor: u32, patch: u32) -> EngineTarget {
        EngineTarget::new(
            EngineId::CuraEngine,
            EngineVersion::new(major, minor, patch),
        )
    }

    #[test]
    fn key_map_table_covers_all_engines_and_versions() {
        use SettingKey as K;
        let cases: &[(EngineTarget, K, Option<&[&str]>)] = &[
            // OrcaSlicer 2.5.4 (pinned)
            (
                orca(2, 5, 4),
                K::SmallAreaFlow,
                Some(&["small_area_infill_flow_compensation"]),
            ),
            (
                orca(2, 5, 4),
                K::ReduceCrossingWall,
                Some(&["reduce_crossing_wall"]),
            ),
            (
                orca(2, 5, 4),
                K::MinLayerTime,
                Some(&["slow_down_layer_time"]),
            ),
            (orca(2, 5, 4), K::BridgeFan, Some(&["overhang_fan_speed"])),
            (
                orca(2, 5, 4),
                K::InternalBridgeFan,
                Some(&["internal_bridge_fan_speed"]),
            ),
            (
                orca(2, 5, 4),
                K::PreciseOuterWall,
                Some(&["precise_outer_wall"]),
            ),
            (
                orca(2, 5, 4),
                K::FilamentShrinkageZ,
                Some(&["filament_shrinkage_compensation_z"]),
            ),
            // OrcaSlicer < 2.3.0
            (orca(2, 2, 0), K::InternalBridgeFan, None),
            (orca(2, 2, 0), K::BridgeSpeed, Some(&["bridge_speed"])),
            // Bambu Studio 02.01 & 02.09
            (bambu(2, 1, 0), K::ScarfSeam, None),
            (bambu(2, 2, 0), K::ScarfSeam, Some(&["seam_slope_type"])),
            (bambu(2, 9, 2), K::ScarfSeam, Some(&["seam_slope_type"])),
            (bambu(2, 9, 2), K::SmallAreaFlow, None),
            (bambu(2, 9, 2), K::InternalBridgeFan, None),
            (bambu(2, 9, 2), K::FilamentShrinkageZ, None),
            (bambu(2, 9, 2), K::BridgeFan, Some(&["overhang_fan_speed"])),
            (
                bambu(2, 9, 2),
                K::ReduceCrossingWall,
                Some(&["reduce_crossing_wall"]),
            ),
            (
                bambu(2, 9, 2),
                K::MinLayerTime,
                Some(&["slow_down_layer_time"]),
            ),
            // Creality-format profiles
            (
                creality(7, 3, 3),
                K::SmallAreaFlow,
                Some(&["small_area_infill_flow_compensation"]),
            ),
            // Creality Print 8.0 has no internal_bridge_fan_speed (nor did the
            // Creality vendor bundle); skip rather than silently drop.
            (creality(7, 3, 3), K::InternalBridgeFan, None),
            (creality(8, 0, 0), K::InternalBridgeFan, None),
            (
                creality(8, 0, 0),
                K::FlushMultiplier,
                Some(&["default_flush_multiplier"]),
            ),
            (
                creality(7, 3, 3),
                K::FlushMultiplier,
                Some(&["default_flush_multiplier"]),
            ),
            (orca(2, 5, 4), K::FlushMultiplier, Some(&["flush_multiplier"])),
            (
                creality(7, 3, 3),
                K::FilamentShrinkageZ,
                Some(&["filament_shrinkage_compensation_z"]),
            ),
            (
                creality(7, 3, 3),
                K::BridgeFan,
                Some(&["overhang_fan_speed"]),
            ),
            (
                creality(7, 3, 3),
                K::ReduceCrossingWall,
                Some(&["reduce_crossing_wall"]),
            ),
            (
                creality(7, 3, 3),
                K::MinLayerTime,
                Some(&["slow_down_layer_time"]),
            ),
            // PrusaSlicer 2.8 & 2.9.8
            (prusa(2, 8, 0), K::ScarfSeam, None),
            (
                prusa(2, 9, 8),
                K::ScarfSeam,
                Some(&["scarf_seam_placement"]),
            ),
            (
                prusa(2, 9, 8),
                K::WallGenerator,
                Some(&["perimeter_generator"]),
            ),
            (prusa(2, 9, 8), K::BridgeFlow, Some(&["bridge_flow_ratio"])),
            (
                prusa(2, 9, 8),
                K::MinLayerTime,
                Some(&["slowdown_below_layer_time"]),
            ),
            (prusa(2, 9, 8), K::MinPrintSpeed, Some(&["min_print_speed"])),
            (
                prusa(2, 9, 8),
                K::SupportOnBuildPlateOnly,
                Some(&["support_material_buildplate_only"]),
            ),
            (
                prusa(2, 9, 8),
                K::ReduceCrossingWall,
                Some(&["avoid_crossing_perimeters"]),
            ),
            (
                prusa(2, 9, 8),
                K::FilamentFlowRatio,
                Some(&["extrusion_multiplier"]),
            ),
            (prusa(2, 9, 8), K::BridgeFan, Some(&["bridge_fan_speed"])),
            (prusa(2, 9, 8), K::PreciseOuterWall, None),
            (prusa(2, 9, 8), K::SmallAreaFlow, None),
            // Cura 5.14.1
            (cura(5, 14, 1), K::WallGenerator, None),
            (cura(5, 14, 1), K::PreciseOuterWall, None),
            (cura(5, 14, 1), K::SmallAreaFlow, None),
            (cura(5, 14, 1), K::ReduceCrossingWall, None),
            (
                cura(5, 14, 1),
                K::BridgeSpeed,
                Some(&["bridge_skin_speed", "bridge_wall_speed"]),
            ),
            (
                cura(5, 14, 1),
                K::BridgeFlow,
                Some(&["bridge_skin_material_flow", "bridge_wall_material_flow"]),
            ),
            (cura(5, 14, 1), K::BridgeFan, Some(&["bridge_fan_speed"])),
            (
                cura(5, 14, 1),
                K::MinLayerTime,
                Some(&["cool_min_layer_time"]),
            ),
            (cura(5, 14, 1), K::MinPrintSpeed, Some(&["cool_min_speed"])),
            (
                cura(5, 14, 1),
                K::FilamentFlowRatio,
                Some(&["material_flow"]),
            ),
            (
                cura(5, 14, 1),
                K::SupportOnBuildPlateOnly,
                Some(&["support_type"]),
            ),
        ];

        for &(target, key, expected) in cases {
            match (resolve(target, key, None), expected) {
                (EngineKeySupport::Supported(b), Some(keys)) => {
                    assert_eq!(b.keys, keys, "{target:?} {key:?}");
                }
                (EngineKeySupport::Unsupported { reason }, None) => {
                    assert!(reason.contains("Skipped"), "{target:?} {key:?}: {reason}");
                }
                (actual, exp) => {
                    panic!("{target:?} {key:?}: expected {exp:?}, got {actual:?}");
                }
            }
        }
    }

    #[test]
    fn bambu_family_never_maps_to_forbidden_keys() {
        for target in [orca(2, 5, 4), bambu(2, 9, 2), creality(7, 3, 3)] {
            for spec in super::super::SETTINGS {
                if let EngineKeySupport::Supported(b) = resolve(target, spec.key, None) {
                    for key in b.keys {
                        assert!(
                            !FORBIDDEN_BAMBU_FAMILY_KEYS.contains(key),
                            "{target:?} {:?} emitted forbidden key {key}",
                            spec.key
                        );
                    }
                    for (comp, _) in b.companions {
                        assert!(
                            !FORBIDDEN_BAMBU_FAMILY_KEYS.contains(comp),
                            "{target:?} {:?} emitted forbidden companion {comp}",
                            spec.key
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn version_defaults_and_shapes_match_spec() {
        assert_eq!(default_precise_outer_wall(orca(2, 3, 0)), Some(false));
        assert_eq!(default_precise_outer_wall(orca(2, 3, 1)), Some(true));
        assert_eq!(default_precise_outer_wall(orca(2, 5, 4)), Some(true));
        assert_eq!(default_precise_outer_wall(bambu(2, 9, 2)), Some(false));
        assert_eq!(default_precise_outer_wall(creality(7, 3, 3)), Some(false));
        assert_eq!(default_precise_outer_wall(prusa(2, 9, 8)), None);
        assert_eq!(default_precise_outer_wall(cura(5, 14, 1)), None);

        // Bridge speed default shape
        let shape = |t: EngineTarget| match resolve(t, SettingKey::BridgeSpeed, None) {
            EngineKeySupport::Supported(b) => b.default_shape,
            EngineKeySupport::Unsupported { .. } => panic!("bridge_speed unsupported"),
        };
        assert_eq!(shape(orca(2, 5, 4)), ValueShape::ListString);
        assert_eq!(shape(orca(2, 4, 0)), ValueShape::ScalarString);
        assert_eq!(shape(bambu(2, 0, 0)), ValueShape::ListString);
        assert_eq!(shape(creality(7, 3, 3)), ValueShape::ListString);

        // Extra key gates
        assert!(resolve_extra_key(bambu(2, 1, 0), "seam_slope_start_height").is_err());
        assert!(resolve_extra_key(bambu(2, 2, 0), "seam_slope_start_height").is_ok());
        assert!(resolve_extra_key(orca(2, 5, 4), "scarf_joint_speed").is_ok());
        assert!(resolve_extra_key(bambu(2, 9, 2), "scarf_joint_speed").is_err());
        assert!((arachne_percent_to_mm(85.0, 0.4) - 0.34).abs() < 1e-6);

        // Scarf defaults
        let b_scarf = scarf_defaults(bambu(2, 9, 2));
        assert!(b_scarf.conditional && b_scarf.inner_walls);
        assert_eq!(b_scarf.start_height, "10%");
        assert_eq!(b_scarf.min_length, "10");
        assert!(!b_scarf.override_filament_scarf_seam_setting);
        let o_scarf = scarf_defaults(orca(2, 5, 4));
        assert!(!o_scarf.conditional && !o_scarf.inner_walls);
        assert_eq!(o_scarf.start_height, "0");
        assert_eq!(o_scarf.min_length, "20");

        // AI review whitelist excludes unsupported keys
        let prusa_allowed = allowed_keys(prusa(2, 9, 8));
        assert!(!prusa_allowed.contains(&SettingKey::PreciseOuterWall));
        assert!(!prusa_allowed.contains(&SettingKey::SmallAreaFlow));
        assert!(prusa_allowed.contains(&SettingKey::BridgeFlow));
    }

    #[test]
    fn creality_print_8_override_keys_are_known_to_the_vendor_bundle() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../data/print3d/creality/creality_print_8_vendor_keys.json"
        ))
        .unwrap();
        let known: std::collections::BTreeSet<&str> = fixture["keys"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        let target = creality(8, 0, 0);
        let mut unknown = Vec::new();
        for key in allowed_keys(target) {
            let EngineKeySupport::Supported(binding) = resolve(target, key, None) else {
                continue;
            };
            if binding.scope == KeyScope::Job {
                continue;
            }
            for name in binding.keys.iter().chain(binding.companions.iter().map(|(k, _)| k)) {
                if !known.contains(name) {
                    unknown.push(format!("{key:?} → {name}"));
                }
            }
        }
        assert!(
            unknown.is_empty(),
            "Creality Print 8.0 vendor bundle is missing override keys (silent drops):\n{}",
            unknown.join("\n")
        );
    }
}
