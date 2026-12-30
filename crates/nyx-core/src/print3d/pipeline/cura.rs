//! CuraEngine. It takes one STL and every setting on its command line, and
//! evaluates no formulas: a value Cura's own window derives from another has to
//! be given here, or the engine uses a default for some other printer.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::gcode::{render, Names, Part};
use super::job::{bounds, plain_3mf, shapes};
use super::settings::{plain, Settings};
use super::{invalid, simple_job, Output, Plan, SliceEngine, SliceError, SliceJob, SliceProgress};
use crate::paths::plain_path;
use crate::print3d::threemf::MeshData;

pub(super) struct CuraEngine;

impl SliceEngine for CuraEngine {
    fn plan(&self, job: &SliceJob<'_>, program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        simple_job("CuraEngine", job)?;
        let definitions = definitions(program).ok_or_else(|| {
            invalid("CuraEngine's printer definitions weren't found beside it. Install it from Settings, or choose another slicer")
        })?;
        let shapes = shapes(job)?;
        let (min, max) = bounds(&shapes).ok_or_else(|| invalid("the models have no shape"))?;
        let settings = Settings::new(job.profiles)?;
        let part = Part {
            min,
            max,
            now_ms: crate::now_ms(),
        };
        let project = plain_3mf(&shapes)?;
        let (input, out) = (dir.join("job.stl"), dir.join("out"));
        fs::create_dir_all(&out).map_err(|e| invalid(e.to_string()))?;
        fs::write(&input, stl(&shapes)).map_err(|e| invalid(e.to_string()))?;
        let mut args: Vec<OsString> =
            vec!["slice".into(), "-p".into(), "-j".into(), definitions.into()];
        let values = values(&settings, &part)?;
        let set = |(key, value): &(String, String)| ["-s".into(), format!("{key}={value}").into()];
        args.extend(values.iter().flat_map(set));
        // The nozzle has settings of its own and falls back to the engine's
        // defaults, such as 2.85 mm filament, not to the ones above.
        args.push("-e0".into());
        let of_nozzle = |(key, _): &&(String, String)| !key.ends_with("_gcode");
        args.extend(values.iter().filter(of_nozzle).flat_map(set));
        args.push("-o".into());
        args.push(out.join("plate_1.gcode").into());
        args.push("-l".into());
        args.push(input.into());
        Ok(Plan {
            args,
            pipe_at: None,
            output: Output::Gcode { dir: out, project },
            repairs: Vec::new(),
        })
    }

    /// `Progress: support processed in 0.012s`, once each step is done.
    fn progress(&self, line: &str) -> Option<SliceProgress> {
        let (_, step) = line.split_once("Progress: ")?;
        let (percent, message) = match step.split_whitespace().next()? {
            "slice" => (15, "Finding layers"),
            "layerparts" => (25, "Generating walls"),
            "inset+skin" => (55, "Generating supports"),
            "support" => (65, "Writing G-code"),
            "export" | "process" => (100, "Done"),
            _ => return None,
        };
        Some(SliceProgress {
            percent,
            message: message.into(),
        })
    }
}

/// `fdmprinter.def.json`, which names every setting, where Cura's packages
/// keep it: beside the engine, in `share`, or in a Mac app's resources.
fn definitions(program: &Path) -> Option<PathBuf> {
    let program = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let program = plain_path(&program);
    let file = Path::new("resources/definitions/fdmprinter.def.json");
    program.ancestors().skip(1).take(4).find_map(|dir| {
        ["share/cura", "Resources/share/cura", "cura", ""]
            .iter()
            .map(|sub| dir.join(sub).join(file))
            .find(|path| path.is_file())
    })
}

/// Every shape in one binary STL.
fn stl(meshes: &[MeshData]) -> Vec<u8> {
    let count: usize = meshes.iter().map(|m| m.triangles.len()).sum();
    let mut out = vec![0u8; 80];
    out.extend((count as u32).to_le_bytes());
    for mesh in meshes {
        for triangle in &mesh.triangles {
            out.extend([0u8; 12]);
            for value in triangle.iter().flat_map(|n| mesh.vertices[*n]) {
                out.extend((value as f32).to_le_bytes());
            }
            out.extend([0u8; 2]);
        }
    }
    out
}

fn values(s: &Settings<'_>, part: &Part) -> Result<Vec<(String, String)>, SliceError> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut set = |keys: &[&str], value: String| {
        out.extend(keys.iter().map(|key| (key.to_string(), value.clone())));
    };
    let number = |key: &str, other: f64| s.number(key).unwrap_or(other);
    let names = Names::new(s, part);
    let gcode = |key: &str| -> Result<String, SliceError> {
        render(&s.text(key).unwrap_or_default(), &names)
            .map_err(|why| invalid(format!("CuraEngine can't use this printer's {key}: {why}")))
    };

    // The printer. The models already stand where they print.
    let [width, depth, height] = s.bed.size;
    set(&["machine_width"], plain(width));
    set(&["machine_depth"], plain(depth));
    set(&["machine_height"], plain(height));
    set(&["machine_center_is_zero", "center_object"], "false".into());
    // The engine counts a model's place from the middle of the bed.
    set(&["mesh_position_x"], plain(-width / 2.0));
    set(&["mesh_position_y"], plain(-depth / 2.0));
    set(&["machine_nozzle_size"], plain(s.nozzle));
    set(&["machine_gcode_flavor"], "RepRap (Marlin/Sprinter)".into());
    set(&["relative_extrusion"], s.relative_extrusion().to_string());
    let mut start = s.heated(&gcode("machine_start_gcode")?);
    let filament = gcode("filament_start_gcode")?;
    let advance = s.pressure_advance().unwrap_or_default();
    for more in [filament.trim(), &advance] {
        if !more.is_empty() {
            start = format!("{}\n{more}", start.trim_end());
        }
    }
    set(&["machine_start_gcode"], start);
    let end = format!(
        "{}\n{}",
        gcode("filament_end_gcode")?,
        gcode("machine_end_gcode")?
    );
    set(&["machine_end_gcode"], end.trim_start().into());
    // The start G-code already heats up.
    set(
        &["material_print_temp_prepend", "material_bed_temp_prepend"],
        "false".into(),
    );
    set(
        &["material_print_temp_wait", "material_bed_temp_wait"],
        "false".into(),
    );

    // Layers and walls.
    set(&["layer_height"], plain(s.layer));
    set(&["layer_height_0"], plain(s.first_layer));
    let walls = number("wall_loops", 2.0);
    set(&["wall_line_count"], plain(walls));
    let outer_width = s.width("outer_wall_line_width");
    let inner_width = s.width("inner_wall_line_width");
    set(
        &["wall_thickness"],
        plain(outer_width + inner_width * (walls - 1.0).max(0.0)),
    );
    let shells = |layers: &str, thickness: &str| {
        let least = (number(thickness, 0.0) / s.layer - 1e-6).ceil().max(0.0);
        let layers = number(layers, 4.0);
        if layers > 0.0 {
            layers.max(least)
        } else {
            0.0
        }
    };
    let top = shells("top_shell_layers", "top_shell_thickness");
    let bottom = shells("bottom_shell_layers", "bottom_shell_thickness");
    set(&["top_layers"], plain(top));
    set(&["bottom_layers", "initial_bottom_layers"], plain(bottom));
    set(&["roofing_layer_count", "flooring_layer_count"], "0".into());
    let outer_first = s
        .text("wall_sequence")
        .is_some_and(|w| w.starts_with("outer wall"));
    set(
        &["inset_direction"],
        if outer_first {
            "outside_in"
        } else {
            "inside_out"
        }
        .into(),
    );
    let seam = match s.text("seam_position").as_deref() {
        Some("nearest") => "shortest",
        Some("back") => "back",
        Some("random") => "random",
        _ => "sharpest_corner",
    };
    set(&["z_seam_type"], seam.into());
    set(&["magic_spiralize"], s.on("spiral_mode").to_string());
    set(
        &["xy_offset"],
        plain(number("xy_contour_compensation", 0.0)),
    );
    set(
        &["xy_offset_layer_0"],
        plain(-number("elefant_foot_compensation", 0.0)),
    );

    // Line widths.
    let first_line = s.width("initial_layer_line_width");
    let sparse_width = s.width("sparse_infill_line_width");
    let solid_width = s.width("internal_solid_infill_line_width");
    let support_width = s.width("support_line_width");
    set(&["line_width"], plain(s.width("line_width")));
    set(
        &["wall_line_width", "wall_line_width_0"],
        plain(outer_width),
    );
    set(&["wall_line_width_x"], plain(inner_width));
    set(&["skin_line_width"], plain(solid_width));
    set(&["infill_line_width"], plain(sparse_width));
    set(&["skirt_brim_line_width"], plain(first_line));
    set(
        &[
            "support_line_width",
            "support_interface_line_width",
            "support_roof_line_width",
            "support_bottom_line_width",
        ],
        plain(support_width),
    );
    set(&["initial_layer_line_width_factor"], "100".into());
    // How thin a wall may get, by the formulas in the engine's definitions.
    set(
        &[
            "min_wall_line_width",
            "min_even_wall_line_width",
            "min_odd_wall_line_width",
            "min_bead_width",
        ],
        plain(s.nozzle * 0.85),
    );
    set(&["min_feature_size"], plain(outer_width / 4.0));

    // Infill. Its distance is what makes the density, more for patterns that
    // cross their own lines.
    let density = s.infill();
    let (pattern, crossings) = match s.text("sparse_infill_pattern").as_deref() {
        Some("gyroid" | "crosshatch") => ("gyroid", 1.0),
        Some("triangles") => ("triangles", 3.0),
        Some("tri-hexagon") => ("trihexagon", 3.0),
        Some("cubic" | "adaptivecubic" | "supportcubic") => ("cubic", 3.0),
        Some("line" | "rectilinear" | "alignedrectilinear") => ("lines", 1.0),
        Some("zig-zag") => ("zigzag", 1.0),
        Some("concentric") => ("concentric", 1.0),
        Some("lightning") => ("lightning", 1.0),
        _ => ("grid", 2.0),
    };
    let (pattern, crossings) = if density >= 100.0 {
        ("lines", 1.0)
    } else {
        (pattern, crossings)
    };
    let distance = if density > 0.0 {
        sparse_width * 100.0 / density * crossings
    } else {
        0.0
    };
    set(&["infill_sparse_density"], plain(density));
    set(&["infill_line_distance"], plain(distance));
    set(&["infill_pattern"], pattern.into());
    set(&["infill_sparse_thickness"], plain(s.layer));
    set(&["zig_zaggify_infill"], (pattern == "gyroid").to_string());
    let overlap = s.infill_overlap() / 100.0 * outer_width;
    set(&["infill_overlap_mm"], plain(overlap));
    set(&["skin_overlap_mm"], plain(overlap / 2.0));
    set(
        &["top_bottom_pattern", "top_bottom_pattern_0"],
        "lines".into(),
    );

    // Speeds. A filament melts only so fast, and only this knows how fast.
    let melts = number("filament_max_volumetric_speed", 0.0);
    let within = |speed: f64, width: f64| {
        let most = melts / (width * s.layer);
        if melts > 0.0 {
            speed.min(most)
        } else {
            speed
        }
    };
    let outer = s.speed("outer_wall_speed", 60.0);
    let inner = s.speed("inner_wall_speed", outer);
    let sparse = s.speed("sparse_infill_speed", inner);
    let solid = s.speed("internal_solid_infill_speed", sparse);
    let support = s.speed("support_speed", sparse);
    let travel = s.speed("travel_speed", 150.0);
    let first = s.first_layer_speed();
    set(
        &["speed_print", "speed_infill"],
        plain(within(sparse, sparse_width)),
    );
    set(
        &["speed_wall", "speed_wall_0"],
        plain(within(outer, outer_width)),
    );
    set(&["speed_wall_x"], plain(within(inner, inner_width)));
    set(
        &["speed_topbottom"],
        plain(within(
            s.speed("top_surface_speed", solid).min(solid),
            solid_width,
        )),
    );
    set(
        &["speed_support", "speed_support_infill"],
        plain(within(support, support_width)),
    );
    set(
        &[
            "speed_support_interface",
            "speed_support_roof",
            "speed_support_bottom",
        ],
        plain(within(
            s.speed("support_interface_speed", support),
            support_width,
        )),
    );
    set(
        &["speed_layer_0", "speed_print_layer_0", "skirt_brim_speed"],
        plain(first),
    );
    set(&["speed_travel"], plain(travel));
    set(&["speed_travel_layer_0"], plain(travel.min(150.0)));
    let bridge = s.speed("bridge_speed", 50.0);
    set(&["bridge_settings_enabled"], "true".into());
    set(&["bridge_wall_speed", "bridge_skin_speed"], plain(bridge));
    if let Some(flow) = s.number("bridge_flow") {
        set(
            &["bridge_skin_material_flow", "bridge_wall_material_flow"],
            plain(flow * 100.0),
        );
    }

    // Accelerations.
    let usual = s.of("default_acceleration", 0.0).unwrap_or(0.0);
    set(
        &["acceleration_enabled", "acceleration_travel_enabled"],
        (usual > 0.0).to_string(),
    );
    // Klipper has no command for jerk.
    set(&["jerk_enabled", "jerk_travel_enabled"], "false".into());
    if usual > 0.0 {
        let of = |key: &str| plain(s.speed(key, usual));
        set(&["acceleration_print"], plain(usual));
        set(&["acceleration_infill"], of("sparse_infill_acceleration"));
        set(
            &["acceleration_wall", "acceleration_wall_0"],
            of("outer_wall_acceleration"),
        );
        set(&["acceleration_wall_x"], of("inner_wall_acceleration"));
        set(&["acceleration_topbottom"], of("top_surface_acceleration"));
        set(
            &[
                "acceleration_support",
                "acceleration_support_infill",
                "acceleration_support_interface",
                "acceleration_support_roof",
                "acceleration_support_bottom",
            ],
            plain(usual),
        );
        set(&["acceleration_travel"], of("travel_acceleration"));
        set(
            &[
                "acceleration_layer_0",
                "acceleration_print_layer_0",
                "acceleration_travel_layer_0",
                "acceleration_skirt_brim",
            ],
            of("initial_layer_acceleration"),
        );
    }

    // The filament.
    let missing = |what: &str| invalid(format!("the filament preset has no {what} temperature"));
    let hot = s
        .nozzle_temperature(false)
        .ok_or_else(|| missing("nozzle"))?;
    let hot_first = s
        .nozzle_temperature(true)
        .ok_or_else(|| missing("nozzle"))?;
    let bed = s.bed_temperature(false).ok_or_else(|| missing("bed"))?;
    let bed_first = s.bed_temperature(true).ok_or_else(|| missing("bed"))?;
    set(
        &["material_diameter"],
        plain(number("filament_diameter", 1.75)),
    );
    set(
        &[
            "material_print_temperature",
            "default_material_print_temperature",
            "material_final_print_temperature",
            "material_initial_print_temperature",
        ],
        plain(hot),
    );
    set(&["material_print_temperature_layer_0"], plain(hot_first));
    set(
        &[
            "material_bed_temperature",
            "default_material_bed_temperature",
        ],
        plain(bed),
    );
    set(&["material_bed_temperature_layer_0"], plain(bed_first));
    let flow = plain(number("filament_flow_ratio", 1.0) * 100.0);
    set(
        &[
            "material_flow",
            "wall_material_flow",
            "wall_0_material_flow",
            "wall_x_material_flow",
            "skin_material_flow",
            "infill_material_flow",
            "skirt_brim_material_flow",
            "support_material_flow",
            "support_interface_material_flow",
            "support_roof_material_flow",
            "support_bottom_material_flow",
            "material_flow_layer_0",
            "wall_0_material_flow_layer_0",
            "wall_x_material_flow_layer_0",
            "skin_material_flow_layer_0",
        ],
        flow,
    );
    let length = s.retraction("retraction_length").unwrap_or(0.8);
    let speed = s.retraction("retraction_speed").unwrap_or(40.0);
    set(&["retraction_enable"], (length > 0.0).to_string());
    set(&["retraction_amount"], plain(length));
    set(
        &["retraction_speed", "retraction_retract_speed"],
        plain(speed),
    );
    // Zero means the same speed both ways.
    let back = s
        .retraction("deretraction_speed")
        .filter(|v| *v > 0.0)
        .unwrap_or(speed);
    set(&["retraction_prime_speed"], plain(back));
    set(
        &["retraction_min_travel"],
        plain(s.retraction("retraction_minimum_travel").unwrap_or(1.0)),
    );
    let hop = s.retraction("z_hop").unwrap_or(0.0);
    set(&["retraction_hop_enabled"], (hop > 0.0).to_string());
    set(&["retraction_hop"], plain(hop));

    // Cooling.
    let fan = number("fan_max_speed", 100.0);
    let fan_low = number("fan_min_speed", fan);
    set(&["cool_fan_enabled"], (fan > 0.0).to_string());
    set(&["cool_fan_speed", "cool_fan_speed_min"], plain(fan_low));
    set(&["cool_fan_speed_max"], plain(fan));
    set(&["cool_fan_speed_0"], "0".into());
    let fan_layer = number("close_fan_the_first_x_layers", 1.0).max(0.0) + 1.0;
    set(&["cool_fan_full_layer"], plain(fan_layer));
    set(
        &["cool_fan_full_at_height"],
        plain(s.first_layer + (fan_layer - 1.0) * s.layer),
    );
    set(
        &["cool_min_layer_time"],
        plain(number("slow_down_layer_time", 5.0)),
    );
    set(
        &["cool_min_layer_time_fan_speed_max"],
        plain(number("fan_cooling_layer_time", 60.0)),
    );
    set(
        &["cool_min_speed"],
        plain(number("slow_down_min_speed", 10.0)),
    );
    set(&["cool_min_temperature"], plain(hot));
    set(
        &["bridge_fan_speed"],
        plain(number("overhang_fan_speed", fan)),
    );

    // Supports. Its overhang angle counts from upright, the presets' from flat.
    let supports = s.on("enable_support");
    set(&["support_enable"], supports.to_string());
    if supports {
        let tree = s
            .text("support_type")
            .is_some_and(|t| t.starts_with("tree"));
        set(
            &["support_structure"],
            if tree { "tree" } else { "normal" }.into(),
        );
        let everywhere = !s.on("support_on_build_plate_only");
        set(
            &["support_type"],
            if everywhere {
                "everywhere"
            } else {
                "buildplate"
            }
            .into(),
        );
        let angle = number("support_threshold_angle", 30.0);
        // 0 leaves the angle to the slicer; 45 is its own usual one.
        let angle = if angle > 0.0 { 90.0 - angle } else { 45.0 };
        set(&["support_angle"], plain(angle));
        let gap = number("support_top_z_distance", s.layer);
        set(&["support_z_distance", "support_top_distance"], plain(gap));
        set(
            &["support_bottom_distance"],
            plain(number("support_bottom_z_distance", gap)),
        );
        let beside = number("support_object_xy_distance", 0.35);
        set(
            &["support_xy_distance", "support_xy_distance_overhang"],
            plain(beside),
        );
        let spacing = number("support_base_pattern_spacing", 2.5) + support_width;
        set(&["support_pattern"], "lines".into());
        set(
            &[
                "support_line_distance",
                "support_initial_layer_line_distance",
            ],
            plain(spacing),
        );
        set(
            &["support_infill_rate"],
            plain(support_width * 100.0 / spacing),
        );
        set(&["support_infill_sparse_thickness"], plain(s.layer));
        let layers = number("support_interface_top_layers", 2.0);
        let between = number("support_interface_spacing", 0.5) + support_width;
        set(
            &["support_interface_enable", "support_roof_enable"],
            (layers > 0.0).to_string(),
        );
        set(&["support_bottom_enable"], "false".into());
        set(
            &["support_interface_height", "support_roof_height"],
            plain(layers * s.layer),
        );
        set(
            &["support_interface_density", "support_roof_density"],
            plain(support_width * 100.0 / between),
        );
        set(&["support_roof_line_distance"], plain(between));
        // A tree stops the slice when either of the first two is missing. The
        // rest is by the formulas in the engine's definitions.
        set(&["support_extruder_nr"], "0".into());
        set(&["support_z_seam_away_from_model"], "true".into());
        let lean = angle.clamp(20.0, 85.0);
        set(&["support_tree_angle"], plain(lean));
        set(&["support_tree_angle_slow"], plain(lean * 2.0 / 3.0));
        set(&["support_tree_tip_diameter"], plain(support_width * 2.0));
        set(
            &["support_tree_top_rate"],
            if layers > 0.0 { "30" } else { "10" }.into(),
        );
        set(
            &["support_tree_rest_preference"],
            if everywhere { "graceful" } else { "buildplate" }.into(),
        );
    }
    let brim = s.brim();
    if number("raft_layers", 0.0) > 0.0 {
        return Err(invalid("CuraEngine can't print this process's raft from Print Lab. Choose another process or slicer"));
    }
    set(
        &["adhesion_type"],
        if brim.is_some() { "brim" } else { "none" }.into(),
    );
    if let Some(brim) = brim {
        set(&["brim_width"], plain(brim));
        set(&["brim_line_count"], plain((brim / first_line).ceil()));
        set(&["brim_gap"], plain(number("brim_object_gap", 0.0)));
        set(&["brim_location"], "outside".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_steps_become_progress() {
        let read = |line| CuraEngine.progress(line).map(|p| (p.percent, p.message));
        assert_eq!(
            read("[2026-04-20 17:00:05.123] [info] Progress: inset+skin processed in 0.120s"),
            Some((55, "Generating supports".to_string()))
        );
        assert_eq!(
            read("Progress: export processed in 1s"),
            Some((100, "Done".into()))
        );
        assert_eq!(read("[info] Layer count: 100"), None);
    }

    #[test]
    fn definitions_are_found_where_cura_keeps_them() {
        let scratch = crate::print3d::plate::Scratch::new().unwrap();
        let root = plain_path(&fs::canonicalize(&scratch.0).unwrap());
        for (program, shared) in [
            ("a/CuraEngine", "a/share/cura"),
            ("b/bin/CuraEngine", "b/share/cura"),
            (
                "c.app/Contents/MacOS/CuraEngine",
                "c.app/Contents/Resources/share/cura",
            ),
        ] {
            let program = root.join(program);
            fs::create_dir_all(program.parent().unwrap()).unwrap();
            fs::write(&program, "").unwrap();
            assert_eq!(definitions(&program), None);
            let folder = root.join(shared).join("resources/definitions");
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join("fdmprinter.def.json");
            fs::write(&file, "{}").unwrap();
            assert_eq!(definitions(&program), Some(file));
        }
    }
}
