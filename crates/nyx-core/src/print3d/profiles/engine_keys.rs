//! Profiles are kept in Orca units. Translate only at the printer-independent
//! .ini and command-line boundaries, using the same limits as the session.
use super::{SettingKey as K, SettingValue};
use crate::print3d::engines::{engine, EngineId};

/// None means this is an older setting handled by its adapter. An empty list
/// means the engine doesn't implement this setting.
pub(crate) fn keys(id: EngineId, key: K) -> Option<&'static [&'static str]> {
    use EngineId::*;
    Some(match (id, key) {
        (PrusaSlicer, K::WallGenerator) => &["perimeter_generator"],
        (PrusaSlicer, K::BridgeSpeed) => &["bridge_speed"],
        (PrusaSlicer, K::BridgeFlow) => &["bridge_flow_ratio"],
        (PrusaSlicer, K::FlowRatio) => &["extrusion_multiplier"],
        (PrusaSlicer, K::FilamentShrink) => &["filament_shrinkage_compensation_xy"],
        (PrusaSlicer, K::FilamentShrinkZ) => &["filament_shrinkage_compensation_z"],
        (PrusaSlicer, K::MinLayerTime) => &["slowdown_below_layer_time"],
        (PrusaSlicer, K::AvoidCrossingWalls) => &["avoid_crossing_perimeters"],
        (PrusaSlicer, K::SupportOnBuildPlateOnly) => &["support_material_buildplate_only"],
        (PrusaSlicer | CuraEngine, K::BridgeFan) => &["bridge_fan_speed"],
        (CuraEngine, K::BridgeSpeed) => &["bridge_wall_speed", "bridge_skin_speed"],
        (CuraEngine, K::BridgeFlow) => &["bridge_wall_material_flow", "bridge_skin_material_flow"],
        (CuraEngine, K::FlowRatio) => &["material_flow"],
        (CuraEngine, K::FilamentShrink) => &["material_shrinkage_percentage_xy"],
        (CuraEngine, K::FilamentShrinkZ) => &["material_shrinkage_percentage_z"],
        (CuraEngine, K::MinLayerTime) => &["cool_min_layer_time"],
        (CuraEngine, K::SupportOnBuildPlateOnly) => &["support_type"],
        (CuraEngine, K::WallGenerator | K::AvoidCrossingWalls)
        | (PrusaSlicer | CuraEngine, K::PreciseOuterWall | K::SmallAreaFlowCompensation)
        | (BambuStudio, K::SmallAreaFlowCompensation | K::FilamentShrinkZ) => &[],
        _ => return None,
    })
}

pub fn check(id: EngineId, key: K, value: &SettingValue) -> Result<(), String> {
    let supported = match keys(id, key) {
        Some(names) => !names.is_empty(),
        None => {
            !matches!(id, EngineId::PrusaSlicer | EngineId::CuraEngine)
                || key.carried_by_every_engine(value)
        }
    };
    if !supported {
        return Err(format!(
            "{} doesn't take {} from Print Lab.",
            engine(id).name,
            key.label()
        ));
    }
    if key.measured_size() {
        let measured = value
            .number()
            .ok_or("Measured size must be a percentage.")?;
        shrinkage(id, measured)?;
    }
    Ok(())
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

/// Even an imported preset or a pre-existing project may carry a foreign key.
pub(crate) fn unsupported_json(id: EngineId, name: &str) -> bool {
    matches!(
        name,
        "small_area_flow_compensation"
            | "bridge_fan_speed"
            | "avoid_crossing_walls"
            | "min_layer_time"
    ) || (name == "internal_bridge_fan_speed" && id != EngineId::OrcaSlicer)
        || (id == EngineId::BambuStudio
            && matches!(
                name,
                "small_area_infill_flow_compensation"
                    | "small_area_infill_flow_compensation_model"
                    | "filament_shrinkage_compensation_z"
            ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use EngineId::*;

    #[test]
    fn size_round_trips_for_every_supported_axis() {
        for id in [
            OrcaSlicer,
            CrealityPrint,
            BambuStudio,
            PrusaSlicer,
            CuraEngine,
        ] {
            for key in [K::FilamentShrink, K::FilamentShrinkZ] {
                for measured in [100.0, 99.0, 94.0] {
                    let allowed = check(id, key, &measured.into());
                    if id == BambuStudio && key == K::FilamentShrinkZ {
                        assert!(allowed.is_err());
                        continue;
                    }
                    allowed.unwrap();
                    let written = shrinkage(id, measured).unwrap();
                    let restored = match id {
                        PrusaSlicer => 100.0 - written,
                        CuraEngine => 10000.0 / written,
                        _ => written,
                    };
                    assert!((measured - restored).abs() < 1e-9);
                }
            }
        }
        assert_eq!(shrinkage(PrusaSlicer, 94.0), Ok(6.0));
        assert!(check(PrusaSlicer, K::FilamentShrink, &89.0.into())
            .unwrap_err()
            .contains("−10%"));
    }

    #[test]
    fn unavailable_settings_are_skipped_even_when_toggled_off() {
        for id in [BambuStudio, PrusaSlicer, CuraEngine] {
            assert!(check(id, K::SmallAreaFlowCompensation, &false.into()).is_err());
        }
        for id in [PrusaSlicer, CuraEngine] {
            assert!(check(id, K::PreciseOuterWall, &true.into()).is_err());
        }
        for key in [K::WallGenerator, K::AvoidCrossingWalls] {
            assert!(check(CuraEngine, key, &true.into()).is_err());
            assert!(check(PrusaSlicer, key, &true.into()).is_ok());
        }
    }
}
