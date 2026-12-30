//! PrusaSlicer. It reads one plate of plain shapes and an `.ini` with its own
//! names, so the presets are translated and their G-code filled in first.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::gcode::{render, Names, Part};
use super::job::{bounds, plain_3mf, shapes};
use super::settings::{plain, Settings};
use super::{invalid, simple_job, Output, Plan, SliceEngine, SliceError, SliceJob, SliceProgress};

pub(super) struct PrusaSlicer;

impl SliceEngine for PrusaSlicer {
    fn plan(&self, job: &SliceJob<'_>, _program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        simple_job("PrusaSlicer", job)?;
        let shapes = shapes(job)?;
        let (min, max) = bounds(&shapes).ok_or_else(|| invalid("the models have no shape"))?;
        let settings = Settings::new(job.profiles)?;
        let part = Part {
            min,
            max,
            now_ms: crate::now_ms(),
        };
        let ini = ini(&settings, &part)?;
        let project = plain_3mf(&shapes)?;
        let out = dir.join("out");
        let (input, presets) = (dir.join("job.3mf"), dir.join("presets.ini"));
        let save = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).map_err(|e| invalid(format!("write {}: {e}", path.display())))
        };
        fs::create_dir_all(&out).map_err(|e| invalid(e.to_string()))?;
        save(&input, &project)?;
        save(&presets, ini.as_bytes())?;
        Ok(Plan {
            args: vec![
                "--export-gcode".into(),
                "--dont-arrange".into(),
                "--load".into(),
                presets.into(),
                "--datadir".into(),
                dir.join("data").into(),
                "--output".into(),
                out.join("plate_1.gcode").into(),
                input.into(),
            ],
            pipe_at: None,
            output: Output::Gcode { dir: out, project },
            repairs: Vec::new(),
        })
    }

    /// `20 => Generating perimeters`
    fn progress(&self, line: &str) -> Option<SliceProgress> {
        let (percent, message) = line.split_once("=>")?;
        Some(SliceProgress {
            percent: percent.trim().parse::<u8>().ok()?.min(100),
            message: message.trim().to_string(),
        })
    }
}

/// One line of G-code settings, as the `.ini` holds them.
fn escaped(gcode: &str) -> String {
    gcode
        .replace('\\', "\\\\")
        .replace('\r', "")
        .replace('\n', "\\n")
}

fn ini(s: &Settings<'_>, part: &Part) -> Result<String, SliceError> {
    let mut out = String::new();
    let mut set = |key: &str, value: String| {
        let _ = writeln!(out, "{key} = {value}");
    };
    let number = |key: &str, other: f64| plain(s.number(key).unwrap_or(other));
    let flag = |yes: bool| u8::from(yes).to_string();
    let names = Names::new(s, part);
    let gcode = |key: &str| -> Result<String, SliceError> {
        render(&s.text(key).unwrap_or_default(), &names)
            .map_err(|why| invalid(format!("PrusaSlicer can't use this printer's {key}: {why}")))
    };

    // The printer.
    set("printer_technology", "FFF".into());
    let area = s.list("printable_area");
    set(
        "bed_shape",
        area.ok_or_else(|| invalid("this printer has no build area"))?,
    );
    set("max_print_height", plain(s.bed.size[2]));
    set("nozzle_diameter", plain(s.nozzle));
    let flavor = match s.text("gcode_flavor").as_deref() {
        Some("klipper") => "klipper",
        Some("marlin2") => "marlin2",
        _ => "marlin",
    };
    set("gcode_flavor", flavor.into());
    let relative = s.relative_extrusion();
    set("use_relative_e_distances", flag(relative));
    set("z_offset", number("z_offset", 0.0));
    set(
        "retract_length",
        plain(s.retraction("retraction_length").unwrap_or(0.8)),
    );
    let speed = s.retraction("retraction_speed").unwrap_or(40.0);
    set("retract_speed", plain(speed));
    set(
        "deretract_speed",
        plain(s.retraction("deretraction_speed").unwrap_or(speed)),
    );
    set("retract_lift", plain(s.retraction("z_hop").unwrap_or(0.0)));
    set(
        "retract_before_travel",
        plain(s.retraction("retraction_minimum_travel").unwrap_or(1.0)),
    );
    set(
        "retract_layer_change",
        flag(s.on("retract_when_changing_layer")),
    );
    set("wipe", flag(s.on("wipe")));
    // The limits are for the estimated time; the printer's firmware has its own.
    set("machine_limits_usage", "time_estimate_only".into());
    for (theirs, ours) in [
        ("machine_max_acceleration_x", "machine_max_acceleration_x"),
        ("machine_max_acceleration_y", "machine_max_acceleration_y"),
        ("machine_max_acceleration_z", "machine_max_acceleration_z"),
        ("machine_max_acceleration_e", "machine_max_acceleration_e"),
        (
            "machine_max_acceleration_extruding",
            "machine_max_acceleration_extruding",
        ),
        (
            "machine_max_acceleration_retracting",
            "machine_max_acceleration_retracting",
        ),
        (
            "machine_max_acceleration_travel",
            "machine_max_acceleration_travel",
        ),
        ("machine_max_feedrate_x", "machine_max_speed_x"),
        ("machine_max_feedrate_y", "machine_max_speed_y"),
        ("machine_max_feedrate_z", "machine_max_speed_z"),
        ("machine_max_feedrate_e", "machine_max_speed_e"),
        ("machine_max_jerk_x", "machine_max_jerk_x"),
        ("machine_max_jerk_y", "machine_max_jerk_y"),
        ("machine_max_jerk_z", "machine_max_jerk_z"),
        ("machine_max_jerk_e", "machine_max_jerk_e"),
    ] {
        if let Some(list) = s.list(ours) {
            set(theirs, list);
        }
    }

    // Layers and walls.
    set("layer_height", plain(s.layer));
    set("first_layer_height", plain(s.first_layer));
    set("perimeters", number("wall_loops", 2.0));
    set("top_solid_layers", number("top_shell_layers", 4.0));
    set("bottom_solid_layers", number("bottom_shell_layers", 3.0));
    set(
        "top_solid_min_thickness",
        number("top_shell_thickness", 0.0),
    );
    set(
        "bottom_solid_min_thickness",
        number("bottom_shell_thickness", 0.0),
    );
    let outer_first = s
        .text("wall_sequence")
        .is_some_and(|w| w.starts_with("outer wall"));
    set("external_perimeters_first", flag(outer_first));
    let seam = match s.text("seam_position").as_deref() {
        Some("nearest") => "nearest",
        Some("back") => "rear",
        Some("random") => "random",
        _ => "aligned",
    };
    set("seam_position", seam.into());
    set(
        "perimeter_generator",
        s.text("wall_generator")
            .filter(|w| w == "arachne")
            .unwrap_or("classic".into()),
    );
    set("thin_walls", flag(s.on("detect_thin_wall")));
    set("spiral_vase", flag(s.on("spiral_mode")));
    set(
        "elefant_foot_compensation",
        number("elefant_foot_compensation", 0.0),
    );
    set(
        "xy_size_compensation",
        number("xy_contour_compensation", 0.0),
    );
    set("raft_layers", number("raft_layers", 0.0));
    set(
        "complete_objects",
        flag(s.text("print_sequence").as_deref() == Some("by object")),
    );
    set("skirts", number("skirt_loops", 0.0));
    set("skirt_distance", number("skirt_distance", 2.0));
    let brim = s.brim();
    set(
        "brim_type",
        if brim.is_some() {
            "outer_only"
        } else {
            "no_brim"
        }
        .into(),
    );
    set("brim_width", plain(brim.unwrap_or(0.0)));
    set("brim_separation", number("brim_object_gap", 0.0));

    // Infill.
    set("fill_density", format!("{}%", plain(s.infill())));
    let pattern = match s.text("sparse_infill_pattern").as_deref() {
        // It has no crosshatch; gyroid is the closest that also prints evenly.
        Some("gyroid" | "crosshatch") => "gyroid",
        Some("cubic") => "cubic",
        Some("adaptivecubic") => "adaptivecubic",
        Some("supportcubic") => "supportcubic",
        Some("line" | "zig-zag") => "line",
        Some("rectilinear" | "alignedrectilinear") => "rectilinear",
        Some("tri-hexagon") => "stars",
        Some("triangles") => "triangles",
        Some("honeycomb") => "honeycomb",
        Some("3dhoneycomb") => "3dhoneycomb",
        Some("lightning") => "lightning",
        Some("concentric") => "concentric",
        _ => "grid",
    };
    // Sparse patterns can't be solid.
    set(
        "fill_pattern",
        if s.infill() >= 100.0 {
            "rectilinear"
        } else {
            pattern
        }
        .into(),
    );
    set("fill_angle", number("infill_direction", 45.0));
    set("infill_overlap", format!("{}%", plain(s.infill_overlap())));

    // Line widths, speeds and accelerations.
    for (theirs, ours) in [
        ("extrusion_width", "line_width"),
        ("first_layer_extrusion_width", "initial_layer_line_width"),
        (
            "external_perimeter_extrusion_width",
            "outer_wall_line_width",
        ),
        ("perimeter_extrusion_width", "inner_wall_line_width"),
        ("infill_extrusion_width", "sparse_infill_line_width"),
        (
            "solid_infill_extrusion_width",
            "internal_solid_infill_line_width",
        ),
        ("top_infill_extrusion_width", "top_surface_line_width"),
        ("support_material_extrusion_width", "support_line_width"),
    ] {
        set(theirs, plain(s.width(ours)));
    }
    let outer = s.speed("outer_wall_speed", 60.0);
    let inner = s.speed("inner_wall_speed", outer);
    let sparse = s.speed("sparse_infill_speed", inner);
    let solid = s.speed("internal_solid_infill_speed", sparse);
    for (key, value) in [
        ("external_perimeter_speed", outer),
        ("perimeter_speed", inner),
        (
            "small_perimeter_speed",
            s.speed("small_perimeter_speed", outer),
        ),
        ("infill_speed", sparse),
        ("solid_infill_speed", solid),
        (
            "top_solid_infill_speed",
            s.speed("top_surface_speed", solid),
        ),
        ("gap_fill_speed", s.speed("gap_infill_speed", solid)),
        ("bridge_speed", s.speed("bridge_speed", 50.0)),
        ("support_material_speed", s.speed("support_speed", sparse)),
        (
            "support_material_interface_speed",
            s.speed("support_interface_speed", outer),
        ),
        ("travel_speed", s.speed("travel_speed", 150.0)),
        ("first_layer_speed", s.first_layer_speed()),
    ] {
        set(key, plain(value));
    }
    let usual = s.of("default_acceleration", 0.0).unwrap_or(0.0);
    set("default_acceleration", plain(usual));
    for (theirs, ours) in [
        ("external_perimeter_acceleration", "outer_wall_acceleration"),
        ("perimeter_acceleration", "inner_wall_acceleration"),
        ("infill_acceleration", "sparse_infill_acceleration"),
        (
            "solid_infill_acceleration",
            "internal_solid_infill_acceleration",
        ),
        ("top_solid_infill_acceleration", "top_surface_acceleration"),
        ("first_layer_acceleration", "initial_layer_acceleration"),
        ("travel_acceleration", "travel_acceleration"),
    ] {
        set(theirs, plain(s.speed(ours, usual)));
    }

    // Supports.
    let supports = s.on("enable_support");
    set("support_material", flag(supports));
    set("support_material_auto", flag(supports));
    set(
        "support_material_threshold",
        number("support_threshold_angle", 30.0),
    );
    let tree = s
        .text("support_type")
        .is_some_and(|t| t.starts_with("tree"));
    set(
        "support_material_style",
        if tree { "organic" } else { "grid" }.into(),
    );
    set(
        "support_material_buildplate_only",
        flag(s.on("support_on_build_plate_only")),
    );
    set(
        "avoid_crossing_perimeters",
        flag(s.on("reduce_crossing_wall")),
    );
    if let Some(flow) = s.number("bridge_flow") {
        set("bridge_flow_ratio", plain(flow));
    }
    if let Some(scarf) = s.text("seam_slope_type") {
        let placement = match scarf.as_str() {
            "external" => "contours",
            "all" => "everywhere",
            _ => "nowhere",
        };
        set("scarf_seam_placement", placement.into());
    }
    set(
        "support_material_contact_distance",
        number("support_top_z_distance", 0.2),
    );
    set(
        "support_material_xy_spacing",
        number("support_object_xy_distance", 0.35),
    );
    set(
        "support_material_interface_layers",
        number("support_interface_top_layers", 2.0),
    );
    set(
        "support_material_interface_spacing",
        number("support_interface_spacing", 0.5),
    );
    set(
        "support_material_spacing",
        number("support_base_pattern_spacing", 2.5),
    );

    // The filament.
    set(
        "filament_type",
        s.text("filament_type").unwrap_or("PLA".into()),
    );
    set("filament_diameter", number("filament_diameter", 1.75));
    set("filament_density", number("filament_density", 1.24));
    set("filament_cost", number("filament_cost", 0.0));
    set("extrusion_multiplier", number("filament_flow_ratio", 1.0));
    set(
        "filament_max_volumetric_speed",
        number("filament_max_volumetric_speed", 0.0),
    );
    for (key, degrees) in [
        ("temperature", s.nozzle_temperature(false)),
        ("first_layer_temperature", s.nozzle_temperature(true)),
        ("bed_temperature", s.bed_temperature(false)),
        ("first_layer_bed_temperature", s.bed_temperature(true)),
    ] {
        let degrees =
            degrees.ok_or_else(|| invalid(format!("the filament preset has no {key}")))?;
        set(key, plain(degrees));
    }
    let fan = s.number("fan_max_speed").unwrap_or(100.0);
    set("cooling", flag(s.on("slow_down_for_layer_cooling")));
    set(
        "fan_always_on",
        flag(s.number("fan_min_speed").is_some_and(|f| f > 0.0)),
    );
    set("max_fan_speed", plain(fan));
    set("min_fan_speed", number("fan_min_speed", 35.0));
    set("bridge_fan_speed", number("overhang_fan_speed", fan));
    set(
        "disable_fan_first_layers",
        number("close_fan_the_first_x_layers", 1.0),
    );
    set("full_fan_speed_layer", number("full_fan_speed_layer", 0.0));
    set(
        "fan_below_layer_time",
        plain(s.number("fan_cooling_layer_time").unwrap_or(60.0).round()),
    );
    set(
        "slowdown_below_layer_time",
        plain(s.number("slow_down_layer_time").unwrap_or(5.0).round()),
    );
    set("min_print_speed", number("slow_down_min_speed", 10.0));

    // G-code. The presets heat up themselves.
    set("autoemit_temperature_commands", "0".into());
    set(
        "start_gcode",
        escaped(&s.heated(&gcode("machine_start_gcode")?)),
    );
    set("end_gcode", escaped(&gcode("machine_end_gcode")?));
    let mut start = gcode("filament_start_gcode")?;
    if let Some(advance) = s.pressure_advance() {
        start = format!("{}\n{advance}", start.trim_end());
    }
    let quoted = |text: &str| format!("\"{}\"", escaped(text).replace('"', "\\\""));
    set("start_filament_gcode", quoted(&start));
    set("end_filament_gcode", quoted(&gcode("filament_end_gcode")?));
    // It writes its own notes in the G-code, so they can't be added later.
    if let Some(notes) = s.text("filament_notes") {
        set("filament_notes", quoted(&notes));
    }
    // These run on every layer. PrusaSlicer has the names they use itself.
    let before = s.text("before_layer_change_gcode").unwrap_or_default();
    let mut after = s.text("layer_change_gcode").unwrap_or_default();
    if relative && !before.contains("G92 E0") && !after.contains("G92 E0") {
        after = format!("G92 E0\n{after}");
    }
    set("before_layer_gcode", escaped(&before));
    set("layer_gcode", escaped(&after));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_give_a_percent_and_a_step() {
        let read = |line| PrusaSlicer.progress(line).map(|p| (p.percent, p.message));
        assert_eq!(
            read("10 => Processing triangulated mesh"),
            Some((10, "Processing triangulated mesh".to_string()))
        );
        assert_eq!(read("Slicing result exported to /tmp/a.gcode"), None);
        assert_eq!(read("x => y"), None);
    }
}
