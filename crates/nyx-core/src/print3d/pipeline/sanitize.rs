//! Sanitize 3MF and profile settings before calling a slicer CLI, parse
//! parameter and custom-G-code errors when a slice fails, and build plain-words
//! explanations and one-shot retry fixes.

use std::io::{Cursor, Write};

use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::super::engines::EngineId;
use super::super::layout::main_entry;
use super::super::painted::{attr, broken, open, read_named};
use super::super::profiles::{engine_keys, ResolvedProfiles, SettingKind, SETTINGS};
use super::super::slicer::SliceError;
use super::job::{MAX_INFLATED, PARTS, PRESET_ONLY, PROJECT_SETTINGS};
use super::settings::{plain, text};

/// One slicer-compatibility change applied to a profile or working 3MF copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingRepair {
    pub key: String,
    pub label: String,
    pub old_value: String,
    pub new_value: String,
    pub reason: String,
}

/// Numeric bounds a slicer's CLI enforces.
struct RangeRule {
    key: &'static str,
    min: f64,
    max: f64,
    unit: &'static str,
    orca_bambu_only: bool,
}

const RANGE_RULES: &[RangeRule] = &[
    RangeRule {
        key: "retraction_distances_when_cut",
        min: 10.0,
        max: 18.0,
        unit: "mm",
        orca_bambu_only: true,
    },
    RangeRule {
        key: "filament_retraction_distances_when_cut",
        min: 10.0,
        max: 18.0,
        unit: "mm",
        orca_bambu_only: true,
    },
    RangeRule {
        key: "prime_tower_brim_width",
        min: -1.0,
        max: 100.0,
        unit: "mm",
        orca_bambu_only: false,
    },
    RangeRule {
        key: "support_threshold_angle",
        min: 0.0,
        max: 90.0,
        unit: "°",
        orca_bambu_only: false,
    },
    RangeRule {
        key: "flush_multiplier",
        min: 0.0,
        max: 10.0,
        unit: "×",
        orca_bambu_only: false,
    },
    RangeRule {
        key: "default_flush_multiplier",
        min: 0.0,
        max: 10.0,
        unit: "×",
        orca_bambu_only: false,
    },
];

struct EnumRule {
    key: &'static str,
    bad: &'static [&'static str],
    fallback: &'static str,
    engines: &'static [EngineId],
}

const ENUM_RULES: &[EnumRule] = &[
    EnumRule {
        key: "filament_map_mode",
        bad: &["AutoForSaving", "Auto For Saving"],
        fallback: "Auto For Flush",
        engines: &[
            EngineId::OrcaSlicer,
            EngineId::BambuStudio,
            EngineId::CrealityPrint,
        ],
    },
    EnumRule {
        key: "curr_bed_type",
        bad: &["Epoxy Resin Plate"],
        fallback: "High Temp Plate",
        engines: &[EngineId::OrcaSlicer, EngineId::BambuStudio],
    },
    EnumRule {
        key: "gcode_flavor",
        bad: &["marlin2"],
        fallback: "marlin",
        engines: &[EngineId::BambuStudio],
    },
];

/// Keys written by foreign slicers that OrcaSlicer and Bambu Studio do not define.
const FOREIGN_UNKNOWN_KEYS: &[&str] = &[
    "flush_into_skeleton",
    "creality_ai_detection",
    "creality_print_calibrate",
    "creality_cloud_model_id",
];

/// Variables Creality Print 7.x uses in custom G-code templates that OrcaSlicer
/// and Bambu Studio reject with `-100: Not a variable name`.
const FOREIGN_GCODE_VARS: &[&str] = &[
    "multicolor_method",
    "flush_into_skeleton",
    "flush_length_1",
    "flush_length_2",
    "flush_length_3",
    "flush_length_4",
];

const CUSTOM_GCODE_KEYS: &[&str] = &[
    "machine_start_gcode",
    "machine_end_gcode",
    "change_filament_gcode",
    "layer_gcode",
    "before_layer_change_gcode",
    "time_lapse_gcode",
    "machine_pause_gcode",
    "filament_start_gcode",
    "filament_end_gcode",
];

/// Structured issue parsed from slicer CLI stdout/stderr.
#[derive(Debug, Clone, PartialEq)]
pub enum SlicerIssue {
    OutOfRange {
        key: String,
        value: String,
        min: f64,
        max: f64,
    },
    InvalidValue {
        key: String,
        value: String,
        fallback: Option<String>,
        is_warning: bool,
    },
    UnknownKey {
        key: String,
    },
    CustomGcode {
        key: String,
        line: Option<u32>,
        reason: String,
        snippet: Option<String>,
    },
}

/// Record a compatibility repair, deduplicating repeated keys across embedded
/// 3MF settings and resolved presets.
pub fn record_repair(repairs: &mut Vec<SettingRepair>, next: SettingRepair) {
    if next.old_value == next.new_value {
        return;
    }
    if let Some(existing) = repairs.iter_mut().find(|r| r.key == next.key) {
        existing.new_value = next.new_value;
        existing.reason = next.reason;
        return;
    }
    repairs.push(next);
}

/// Short inline summary for Prepare to print, or `None` when nothing changed.
pub fn format_repair_note(repairs: &[SettingRepair]) -> Option<String> {
    if repairs.is_empty() {
        return None;
    }
    let items: Vec<String> = repairs
        .iter()
        .map(|r| {
            let label = inline_label(&r.label);
            if r.new_value.is_empty() {
                format!("{label} ({}) removed", r.old_value)
            } else {
                format!("{label} {} → {}", r.old_value, r.new_value)
            }
        })
        .collect();
    let count = items.len();
    let noun = if count == 1 { "setting" } else { "settings" };
    Some(format!(
        "Adjusted {count} {noun} for the slicer: {}",
        items.join("; ")
    ))
}

fn inline_label(label: &str) -> String {
    let mut chars = label.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str();
    if rest.starts_with(|c: char| c.is_ascii_uppercase()) {
        label.to_string()
    } else {
        format!("{}{rest}", first.to_ascii_lowercase())
    }
}

/// Human-readable label and unit for any slicer config key.
pub fn setting_label_and_unit(key: &str) -> (String, &'static str) {
    for spec in SETTINGS {
        let matches = match spec.profile_key() {
            Some(k) => k == key,
            None => false,
        };
        if matches {
            let unit = match spec.kind {
                SettingKind::Number { unit, .. } => unit,
                _ => "",
            };
            return (spec.label.to_string(), unit);
        }
    }
    match key {
        "retraction_distances_when_cut" | "filament_retraction_distances_when_cut" => {
            ("Retraction distance when cut".into(), "mm")
        }
        "filament_map_mode" => ("Filament map mode".into(), ""),
        "curr_bed_type" => ("Build plate".into(), ""),
        "gcode_flavor" => ("G-code flavor".into(), ""),
        "machine_start_gcode" => ("Machine start G-code".into(), ""),
        "machine_end_gcode" => ("Machine end G-code".into(), ""),
        "change_filament_gcode" => ("Filament change G-code".into(), ""),
        "layer_gcode" => ("Layer change G-code".into(), ""),
        "before_layer_change_gcode" => ("Before-layer G-code".into(), ""),
        "filament_start_gcode" => ("Filament start G-code".into(), ""),
        "filament_end_gcode" => ("Filament end G-code".into(), ""),
        "prime_tower_brim_width" => ("Prime tower brim width".into(), "mm"),
        _ => {
            let words = key.replace('_', " ");
            let mut chars = words.chars();
            let label = match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => key.to_string(),
            };
            let unit = if key.ends_with("_speed") {
                "mm/s"
            } else if key.ends_with("_temp") || key.ends_with("_temperature") {
                "°C"
            } else if key.ends_with("_width")
                || key.ends_with("_height")
                || key.ends_with("_distance")
                || key.ends_with("_distances")
                || key.ends_with("_length")
            {
                "mm"
            } else {
                ""
            };
            (label, unit)
        }
    }
}

fn format_with_unit(value: &str, unit: &str) -> String {
    match unit {
        "" => value.to_string(),
        "%" | "°" | "°C" | "×" => {
            if value.ends_with(unit) {
                value.to_string()
            } else {
                format!("{value}{unit}")
            }
        }
        _ => format!("{value} {unit}"),
    }
}

/// Sanitize a job's resolved machine, process and filament profiles for `engine`.
pub fn sanitize_profiles(
    engine: EngineId,
    profiles: &ResolvedProfiles,
    repairs: &mut Vec<SettingRepair>,
) -> ResolvedProfiles {
    let mut out = profiles.clone();
    sanitize_map(engine, &mut out.machine, false, repairs);
    sanitize_map(engine, &mut out.process, false, repairs);
    for filament in &mut out.filaments {
        sanitize_map(engine, filament, false, repairs);
    }
    out
}

/// Sanitize a settings map (either a profile or `Metadata/project_settings.config`).
/// When `is_project` is true, preset-only metadata keys that cause OrcaSlicer to
/// silently drop subsequent settings are also stripped.
pub fn sanitize_map(
    engine: EngineId,
    map: &mut Map<String, Value>,
    is_project: bool,
    repairs: &mut Vec<SettingRepair>,
) -> bool {
    let mut changed = false;

    if is_project && matches!(engine, EngineId::OrcaSlicer | EngineId::BambuStudio) {
        for &meta_key in &PRESET_ONLY {
            if meta_key != "from" && map.remove(meta_key).is_some() {
                changed = true;
            }
        }
    }

    if matches!(
        engine,
        EngineId::OrcaSlicer | EngineId::BambuStudio | EngineId::CrealityPrint
    ) {
        // Creality Print 8 renamed the process flush multiplier.
        if engine == EngineId::CrealityPrint {
            if let Some(value) = map.remove("flush_multiplier") {
                if !map.contains_key("default_flush_multiplier") {
                    map.insert("default_flush_multiplier".into(), value);
                    let (label, _) = setting_label_and_unit("flush_multiplier");
                    record_repair(
                        repairs,
                        SettingRepair {
                            key: "flush_multiplier".into(),
                            label,
                            old_value: "flush_multiplier".into(),
                            new_value: "default_flush_multiplier".into(),
                            reason: "renamed for Creality Print 8".into(),
                        },
                    );
                    changed = true;
                }
            }
        }
        let unknown: Vec<String> = map
            .keys()
            .filter(|k| {
                engine_keys::unsupported_json(engine, k)
                    || (engine != EngineId::CrealityPrint
                        && (FOREIGN_UNKNOWN_KEYS.contains(&k.as_str())
                            || k.starts_with("creality_")
                            || k.starts_with("slic3rpe_")))
            })
            .cloned()
            .collect();
        for key in unknown {
            let old = value_summary(map.get(&key));
            map.remove(&key);
            let (label, _) = setting_label_and_unit(&key);
            record_repair(
                repairs,
                SettingRepair {
                    key,
                    label,
                    old_value: old,
                    new_value: String::new(),
                    reason: "removed setting unsupported by slicer".into(),
                },
            );
            changed = true;
        }
    }

    for rule in RANGE_RULES {
        if rule.orca_bambu_only && !matches!(engine, EngineId::OrcaSlicer | EngineId::BambuStudio) {
            continue;
        }
        if clamp_key_in_map(map, rule.key, rule.min, rule.max, rule.unit, repairs) {
            changed = true;
        }
    }

    for rule in ENUM_RULES {
        if !rule.engines.contains(&engine) {
            continue;
        }
        if replace_enum_in_map(map, rule.key, rule.bad, rule.fallback, repairs) {
            changed = true;
        }
    }

    changed
}

fn clamp_key_in_map(
    map: &mut Map<String, Value>,
    key: &str,
    min: f64,
    max: f64,
    unit: &str,
    repairs: &mut Vec<SettingRepair>,
) -> bool {
    let Some(current) = map.get(key).cloned() else {
        return false;
    };
    let Some((next, old_first, new_first)) = clamp_json_value(&current, key, min, max) else {
        return false;
    };
    if key == "retraction_distances_when_cut" {
        if let Some(gcode) = text(map, "change_filament_gcode") {
            let terms = extract_extruder_terms(&current, key);
            if let Some(expr) = per_extruder_gcode_expr(&terms) {
                let updated = rewrite_cut_distance_gcode(&gcode, key, &expr);
                if updated != gcode {
                    map.insert("change_filament_gcode".into(), json!(updated));
                }
            }
        }
    }
    map.insert(key.into(), next);
    let (label, resolved_unit) = setting_label_and_unit(key);
    let effective_unit = if unit.is_empty() { resolved_unit } else { unit };
    record_repair(
        repairs,
        SettingRepair {
            key: key.into(),
            label,
            old_value: old_first,
            new_value: format_with_unit(&new_first, effective_unit),
            reason: format!(
                "clamped to slicer CLI range [{}..{}]",
                plain(min),
                plain(max)
            ),
        },
    );
    true
}

fn clamp_json_value(
    value: &Value,
    key: &str,
    min: f64,
    max: f64,
) -> Option<(Value, String, String)> {
    let force_array = key == "retraction_distances_when_cut";
    match value {
        Value::Number(n) => {
            let raw = n.as_f64()?;
            if !raw.is_finite() || (min..=max).contains(&raw) {
                return None;
            }
            let clamped = raw.clamp(min, max);
            let old_s = plain(raw);
            let new_s = plain(clamped);
            let out = if force_array {
                json!([new_s.clone()])
            } else if n.is_i64() && clamped.fract() == 0.0 {
                json!(clamped as i64)
            } else {
                json!(clamped)
            };
            Some((out, old_s, new_s))
        }
        Value::String(s) => {
            let (replaced, old_first, new_first) = clamp_delimited_numbers(s, min, max)?;
            let out = if force_array {
                json!([replaced])
            } else {
                json!(replaced)
            };
            Some((out, old_first, new_first))
        }
        Value::Array(items) => {
            let mut changed = false;
            let mut first_old = None;
            let mut first_new = None;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(s) => {
                        if let Some((rep, o, n)) = clamp_delimited_numbers(s, min, max) {
                            changed = true;
                            if first_old.is_none() {
                                first_old = Some(o);
                                first_new = Some(n);
                            }
                            out.push(json!(rep));
                        } else {
                            out.push(item.clone());
                        }
                    }
                    Value::Number(num) => {
                        if let Some(raw) = num
                            .as_f64()
                            .filter(|v| v.is_finite() && !(min..=max).contains(v))
                        {
                            let clamped = raw.clamp(min, max);
                            changed = true;
                            if first_old.is_none() {
                                first_old = Some(plain(raw));
                                first_new = Some(plain(clamped));
                            }
                            out.push(json!(plain(clamped)));
                        } else {
                            out.push(item.clone());
                        }
                    }
                    _ => out.push(item.clone()),
                }
            }
            if !changed {
                return None;
            }
            Some((Value::Array(out), first_old?, first_new?))
        }
        _ => None,
    }
}

fn clamp_delimited_numbers(raw: &str, min: f64, max: f64) -> Option<(String, String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "nil" {
        return None;
    }
    let has_percent = trimmed.ends_with('%');
    let mut changed = false;
    let mut first_old = None;
    let mut first_new = None;
    let mut parts_out = Vec::new();
    for part in trimmed.split(',') {
        let clean = part.trim().trim_end_matches('%').trim();
        let Ok(val) = clean.parse::<f64>() else {
            return None;
        };
        if !val.is_finite() {
            return None;
        }
        if !(min..=max).contains(&val) {
            let clamped = val.clamp(min, max);
            let old_s = plain(val);
            let new_s = plain(clamped);
            changed = true;
            if first_old.is_none() {
                first_old = Some(old_s);
                first_new = Some(new_s.clone());
            }
            if has_percent && !trimmed.contains(',') {
                parts_out.push(format!("{new_s}%"));
            } else {
                parts_out.push(new_s);
            }
        } else {
            parts_out.push(part.trim().to_string());
        }
    }
    if !changed {
        return None;
    }
    Some((parts_out.join(","), first_old?, first_new?))
}

fn extract_extruder_terms(value: &Value, key: &str) -> Vec<String> {
    let fallback = || format!("{key}[previous_extruder]");
    let mut out = Vec::new();
    match value {
        Value::Number(n) => {
            if let Some(v) = n.as_f64().filter(|v| v.is_finite()) {
                out.push(plain(v));
            }
        }
        Value::String(s) => push_str_terms(&mut out, s, &fallback),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Number(n) => match n.as_f64().filter(|v| v.is_finite()) {
                        Some(v) => out.push(plain(v)),
                        None => out.push(fallback()),
                    },
                    Value::String(s) => push_str_terms(&mut out, s, &fallback),
                    _ => out.push(fallback()),
                }
            }
        }
        _ => {}
    }
    out
}

fn push_str_terms(out: &mut Vec<String>, raw: &str, fallback: &dyn Fn() -> String) {
    for part in raw.split(',') {
        let clean = part.trim().trim_end_matches('%').trim();
        match clean.parse::<f64>().ok().filter(|v| v.is_finite()) {
            Some(v) => out.push(plain(v)),
            None => out.push(fallback()),
        }
    }
}

fn per_extruder_gcode_expr(values: &[String]) -> Option<String> {
    let first = values.first()?;
    if values.iter().all(|v| v == first) {
        return Some(first.clone());
    }
    let last = values.last()?;
    let mut expr = last.clone();
    for (idx, val) in values[..values.len() - 1].iter().enumerate().rev() {
        expr = format!("(previous_extruder == {idx} ? {val} : {expr})");
    }
    Some(expr)
}

fn rewrite_cut_distance_gcode(gcode: &str, key: &str, expr: &str) -> String {
    let indexed = format!("{key}[previous_extruder]");
    let legacy_bracketed = format!("[{indexed}]");
    let braced = format!("{{{expr}}}");
    gcode
        .replace(&legacy_bracketed, &braced)
        .replace(&indexed, expr)
}

fn replace_enum_in_map(
    map: &mut Map<String, Value>,
    key: &str,
    bad_values: &[&str],
    fallback: &str,
    repairs: &mut Vec<SettingRepair>,
) -> bool {
    let matches_bad = |s: &str| bad_values.iter().any(|b| s.eq_ignore_ascii_case(b));
    let Some(current) = map.get(key).cloned() else {
        return false;
    };
    let (next, old) = match &current {
        Value::String(s) if matches_bad(s.trim()) => (json!(fallback), s.trim().to_string()),
        Value::Array(items) => {
            let mut any = false;
            let mut old_seen = String::new();
            let updated: Vec<Value> = items
                .iter()
                .map(|v| match v.as_str() {
                    Some(s) if matches_bad(s.trim()) => {
                        if !any {
                            old_seen = s.trim().to_string();
                        }
                        any = true;
                        json!(fallback)
                    }
                    _ => v.clone(),
                })
                .collect();
            if !any {
                return false;
            }
            (Value::Array(updated), old_seen)
        }
        _ => return false,
    };
    map.insert(key.into(), next);
    let (label, _) = setting_label_and_unit(key);
    record_repair(
        repairs,
        SettingRepair {
            key: key.into(),
            label,
            old_value: old,
            new_value: fallback.into(),
            reason: format!("replaced unsupported option with {fallback}"),
        },
    );
    true
}

fn value_summary(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .first()
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| json!(a).to_string()),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Summary of what a 3MF package carries for `OrcaSlicer`.
#[derive(Debug, Default)]
pub struct ThreeMfConfigStatus {
    /// True when the 3MF carries embedded project settings or extra `*.config`
    /// files from a non-Orca/non-Nyx slicer (such as Creality Print 7.x or
    /// Bambu Studio), or custom G-code with foreign variables.
    pub foreign_config: bool,
    /// True when a native OrcaSlicer/Nyx 3MF has embedded settings that need
    /// sanitization before passing through.
    pub needs_embedded_sanitize: bool,
}

fn is_orca_or_nyx_application(app: Option<&str>) -> bool {
    let Some(app) = app.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = app.to_ascii_lowercase();
    lower.starts_with("orcaslicer") || lower.starts_with("orca_slicer") || lower.starts_with("nyx")
}

fn extract_application(model_xml: &str) -> Option<String> {
    let head_end = model_xml.find("<resources").unwrap_or(model_xml.len());
    let head = &model_xml[..head_end];
    let re = regex::Regex::new(r#"(?s)<metadata\s[^>]*name="Application"[^>]*>(.*?)</metadata>"#)
        .ok()?;
    let caps = re.captures(head)?;
    Some(caps.get(1)?.as_str().trim().to_string())
}

fn has_foreign_gcode_vars(map: &Map<String, Value>) -> Option<(&'static str, &'static str)> {
    for &key in CUSTOM_GCODE_KEYS {
        let Some(code) = text(map, key) else {
            continue;
        };
        for line in code.lines() {
            let active = line.split(';').next().unwrap_or("");
            if !active.contains(['{', '[']) {
                continue;
            }
            for &var in FOREIGN_GCODE_VARS {
                if active.contains(var) {
                    return Some((key, var));
                }
            }
        }
    }
    None
}

/// Inspect a 3MF archive's embedded settings for `engine` and record any
/// compatibility repairs needed for its embedded config.
pub fn inspect_3mf_for_engine(
    engine: EngineId,
    package: &[u8],
    repairs: &mut Vec<SettingRepair>,
) -> Result<ThreeMfConfigStatus, String> {
    let main = main_entry(package)?;
    let mut archive = open(package)?;
    let mut budget = MAX_INFLATED;

    let mut has_extra_config = false;
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(broken)?;
        let lower = file.name().map_err(broken)?.to_ascii_lowercase();
        if lower.starts_with("metadata/")
            && lower.ends_with(".config")
            && lower != PARTS.to_ascii_lowercase()
            && lower != PROJECT_SETTINGS.to_ascii_lowercase()
            && lower != "metadata/slice_info.config"
        {
            has_extra_config = true;
        }
    }

    let model_xml = read_named(&mut archive, &main, &mut budget)?.unwrap_or_default();
    let app = extract_application(&model_xml);
    let raw_settings = read_named(&mut archive, PROJECT_SETTINGS, &mut budget)?;
    let model_cfg = read_named(&mut archive, PARTS, &mut budget)?;

    let mut status = ThreeMfConfigStatus::default();
    let mut embedded_changed = false;

    if let Some(raw) = &raw_settings {
        if let Ok(mut parsed) = serde_json::from_str::<Map<String, Value>>(raw) {
            if matches!(engine, EngineId::OrcaSlicer) {
                if !is_orca_or_nyx_application(app.as_deref()) {
                    status.foreign_config = true;
                }
                if let Some((gcode_key, var)) = has_foreign_gcode_vars(&parsed) {
                    status.foreign_config = true;
                    let (label, _) = setting_label_and_unit(gcode_key);
                    record_repair(
                        repairs,
                        SettingRepair {
                            key: gcode_key.into(),
                            label,
                            old_value: format!("{{{var}}}"),
                            new_value: "printer preset".into(),
                            reason: format!("replaced foreign custom G-code variable {var}"),
                        },
                    );
                }
            }
            if sanitize_map(engine, &mut parsed, true, repairs) {
                embedded_changed = true;
            }
        }
    }

    if matches!(engine, EngineId::OrcaSlicer) && has_extra_config {
        status.foreign_config = true;
    }

    if let Some(parts_xml) = &model_cfg {
        let (_, xml_changed) = sanitize_model_settings_xml(engine, parts_xml, repairs)?;
        if xml_changed {
            embedded_changed = true;
        }
    }

    status.needs_embedded_sanitize = embedded_changed;
    Ok(status)
}

/// Sanitize per-object metadata overrides in `Metadata/model_settings.config`,
/// keeping geometry, plate assignments, object names, extruders and valid
/// per-object slicer overrides intact.
pub fn sanitize_model_settings_xml(
    engine: EngineId,
    xml: &str,
    repairs: &mut Vec<SettingRepair>,
) -> Result<(String, bool), String> {
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut writer = quick_xml::Writer::new(Cursor::new(Vec::with_capacity(xml.len())));
    let mut changed = false;

    loop {
        match reader.read_event().map_err(broken)? {
            Event::Empty(tag) if tag.local_name().as_ref() == "metadata" => {
                if let Some(replacement) = sanitize_metadata_tag(engine, &tag, repairs)? {
                    changed = true;
                    if let Some(updated) = replacement {
                        writer.write_event(Event::Empty(updated)).map_err(broken)?;
                    }
                } else {
                    writer.write_event(Event::Empty(tag)).map_err(broken)?;
                }
            }
            Event::Eof => break,
            other => writer.write_event(other).map_err(broken)?,
        }
    }

    let bytes = writer.into_inner().into_inner();
    let out = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    Ok((if changed { out } else { xml.to_string() }, changed))
}

fn sanitize_metadata_tag<'a>(
    engine: EngineId,
    tag: &BytesStart<'a>,
    repairs: &mut Vec<SettingRepair>,
) -> Result<Option<Option<BytesStart<'static>>>, String> {
    let Some(key) = attr(tag, "key")? else {
        return Ok(None);
    };
    let Some(val) = attr(tag, "value")? else {
        return Ok(None);
    };
    let key_str = key.as_ref();
    if matches!(
        key_str,
        "name"
            | "extruder"
            | "object_id"
            | "instance_id"
            | "identify_id"
            | "plater_id"
            | "plater_name"
            | "locked"
            | "matrix"
            | "source_file"
            | "source_object_id"
            | "source_volume_id"
    ) {
        return Ok(None);
    }
    let mut temp = Map::new();
    temp.insert(key_str.into(), Value::String(val.as_ref().into()));
    if !sanitize_map(engine, &mut temp, false, repairs) {
        return Ok(None);
    }
    let Some(new_val) = temp.get(key_str) else {
        return Ok(Some(None));
    };
    let rendered = match new_val {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.first().and_then(Value::as_str).unwrap_or_default().into(),
        other => other.to_string(),
    };
    let mut rebuilt = BytesStart::new("metadata");
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(broken)?;
        let k = attribute.key.as_ref();
        if k == "value" {
            rebuilt.push_attribute(("value", rendered.as_str()));
        } else {
            rebuilt.push_attribute((k, attribute.value.as_ref()));
        }
    }
    Ok(Some(Some(rebuilt)))
}

/// Callback for applying extra retry fixes to a settings map.
pub type MapFixFn<'a> = &'a dyn Fn(&mut Map<String, Value>, &mut Vec<SettingRepair>);

/// Write a sanitized working copy of a 3MF archive:
/// - When `strip_project_settings` is true (foreign 3MF in multi-file mode),
///   removes `Metadata/project_settings.config` and foreign `Metadata/*.config`
///   so `--load-settings` supplies clean profiles while keeping geometry, paint,
///   plates and valid per-object overrides.
/// - Otherwise rewrites `Metadata/project_settings.config` and
///   `Metadata/model_settings.config` with sanitized values.
pub fn rewrite_sanitized_3mf(
    engine: EngineId,
    package: &[u8],
    strip_project_settings: bool,
    extra_fixes: Option<MapFixFn<'_>>,
    repairs: &mut Vec<SettingRepair>,
) -> Result<Vec<u8>, String> {
    let mut archive = open(package)?;
    let mut budget = MAX_INFLATED;

    let raw_settings = if strip_project_settings {
        None
    } else {
        read_named(&mut archive, PROJECT_SETTINGS, &mut budget)?
    };
    let new_settings = match raw_settings {
        Some(raw) => {
            let mut map: Map<String, Value> =
                serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            sanitize_map(engine, &mut map, true, repairs);
            if let Some(fix) = extra_fixes {
                fix(&mut map, repairs);
            }
            Some(serde_json::to_vec_pretty(&map).map_err(|e| e.to_string())?)
        }
        None => None,
    };

    let raw_parts = read_named(&mut archive, PARTS, &mut budget)?;
    let new_parts = match raw_parts {
        Some(xml) => {
            let (mut cleaned, _) = sanitize_model_settings_xml(engine, &xml, repairs)?;
            if let Some(fix) = extra_fixes {
                cleaned = apply_extra_fixes_to_model_xml(&cleaned, fix, repairs)?;
            }
            Some(cleaned.into_bytes())
        }
        None => None,
    };

    let options = zip::write::SimpleFileOptions::default();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(package.len())));
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(broken)?;
        let name = file.name().map_err(broken)?.into_owned();
        let lower = name.to_ascii_lowercase();
        let foreign_cfg = lower.starts_with("metadata/")
            && lower.ends_with(".config")
            && lower != PARTS.to_ascii_lowercase()
            && lower != PROJECT_SETTINGS.to_ascii_lowercase()
            && lower != "metadata/slice_info.config";
        if foreign_cfg {
            continue;
        }
        if lower == PROJECT_SETTINGS.to_ascii_lowercase() {
            if let Some(bytes) = &new_settings {
                out.start_file(&name, options).map_err(broken)?;
                out.write_all(bytes).map_err(broken)?;
            }
            continue;
        }
        if lower == PARTS.to_ascii_lowercase() {
            if let Some(bytes) = &new_parts {
                out.start_file(&name, options).map_err(broken)?;
                out.write_all(bytes).map_err(broken)?;
            }
            continue;
        }
        out.raw_copy_file(file).map_err(broken)?;
    }
    Ok(out.finish().map_err(broken)?.into_inner())
}

fn apply_extra_fixes_to_model_xml(
    xml: &str,
    fix: MapFixFn<'_>,
    repairs: &mut Vec<SettingRepair>,
) -> Result<String, String> {
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut writer = quick_xml::Writer::new(Cursor::new(Vec::with_capacity(xml.len())));
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Empty(tag) if tag.local_name().as_ref() == "metadata" => {
                if let (Some(key), Some(val)) = (attr(&tag, "key")?, attr(&tag, "value")?) {
                    let mut map = Map::new();
                    map.insert(key.as_ref().into(), Value::String(val.as_ref().into()));
                    let before = map.clone();
                    fix(&mut map, repairs);
                    if map != before {
                        if let Some(next_val) = map.get(key.as_ref()) {
                            let rendered = value_summary(Some(next_val));
                            let mut rebuilt = BytesStart::new("metadata");
                            for attribute in tag.attributes() {
                                let attribute = attribute.map_err(broken)?;
                                let k = attribute.key.as_ref();
                                if k == "value" {
                                    rebuilt.push_attribute(("value", rendered.as_str()));
                                } else {
                                    rebuilt.push_attribute((k, attribute.value.as_ref()));
                                }
                            }
                            writer.write_event(Event::Empty(rebuilt)).map_err(broken)?;
                        }
                        continue;
                    }
                }
                writer.write_event(Event::Empty(tag)).map_err(broken)?;
            }
            Event::Eof => break,
            other => writer.write_event(other).map_err(broken)?,
        }
    }
    String::from_utf8(writer.into_inner().into_inner()).map_err(|e| e.to_string())
}

/// Parse parameter-validation and custom-G-code errors from slicer output.
pub fn parse_slicer_issues(output: &str) -> Vec<SlicerIssue> {
    let Ok(range_re) = regex::Regex::new(
        r#"^([A-Za-z0-9_]+)\s*:\s*([^\s]+)\s+not in range\s*[\[\(]\s*([-+]?[0-9]*\.?[0-9]+)\s*,\s*([-+]?[0-9]*\.?[0-9]+)\s*[\]\)]"#,
    ) else {
        return Vec::new();
    };
    let Ok(subst_re) = regex::Regex::new(
        r#"value\s+"([^"]*)"\s+for\s+([A-Za-z0-9_]+)\s+is not valid(?:,\s*using\s+"([^"]*)"\s+instead)?"#,
    ) else {
        return Vec::new();
    };
    let Ok(invalid_val_re) = regex::Regex::new(
        r#"^([A-Za-z0-9_]+)\s*:\s*(?:invalid value\s+(.+?)|"?([^"\n]+?)"?\s+is not valid)\s*$"#,
    ) else {
        return Vec::new();
    };
    let Ok(unknown_re) = regex::Regex::new(
        r#"(?i)^(?:unknown|unrecogni[sz]ed)\s+(?:option|key|parameter|setting)[:\s]+['"`]?([A-Za-z0-9_]+)['"`]?$|^([A-Za-z0-9_]+)\s*:\s*(?:unknown|unrecogni[sz]ed)\s+(?:option|key|parameter|setting)"#,
    ) else {
        return Vec::new();
    };
    let Ok(gcode_re) = regex::Regex::new(
        r#"^([A-Za-z0-9_]+)\s+Parsing error(?:\s+at line\s+([0-9]+))?\s*:\s*(.+)$"#,
    ) else {
        return Vec::new();
    };

    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    let mut issues = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        index += 1;
        if line.is_empty() {
            continue;
        }
        let is_warning = line.to_ascii_lowercase().starts_with("warning:");

        if let Some(caps) = gcode_re.captures(line) {
            let key = caps[1].to_string();
            let line_no = caps.get(2).and_then(|m| m.as_str().parse().ok());
            let reason = caps[3].trim().to_string();
            let snippet = lines[index..]
                .iter()
                .copied()
                .find(|next| {
                    !next.is_empty()
                        && !next.chars().all(|c| c == '^' || c == ' ')
                        && !next.starts_with("Please check ")
                        && !next.contains("run found error")
                })
                .map(String::from);
            issues.push(SlicerIssue::CustomGcode {
                key,
                line: line_no,
                reason,
                snippet,
            });
            continue;
        }

        if let Some(caps) = subst_re.captures(line) {
            issues.push(SlicerIssue::InvalidValue {
                key: caps[2].to_string(),
                value: caps[1].to_string(),
                fallback: caps.get(3).map(|m| m.as_str().to_string()),
                is_warning,
            });
            continue;
        }

        let stripped = line
            .strip_prefix("error:")
            .or_else(|| line.strip_prefix("Error:"))
            .map(str::trim)
            .unwrap_or(line);

        if let Some(caps) = range_re.captures(stripped) {
            if let (Ok(min), Ok(max)) = (caps[3].parse::<f64>(), caps[4].parse::<f64>()) {
                issues.push(SlicerIssue::OutOfRange {
                    key: caps[1].to_string(),
                    value: caps[2].to_string(),
                    min,
                    max,
                });
                continue;
            }
        }

        if let Some(caps) = unknown_re.captures(stripped) {
            let key = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            if !key.is_empty() && key != "XDG_RUNTIME_DIR" {
                issues.push(SlicerIssue::UnknownKey { key });
                continue;
            }
        }

        if !stripped.ends_with("error:")
            && !stripped.starts_with('[')
            && !stripped.contains("run found error")
        {
            if let Some(caps) = invalid_val_re.captures(stripped) {
                let key = caps[1].to_string();
                let value = caps
                    .get(2)
                    .or_else(|| caps.get(3))
                    .map(|m| m.as_str().trim().trim_matches('"').to_string())
                    .unwrap_or_default();
                if key != "error" && key != "warning" && !value.is_empty() {
                    issues.push(SlicerIssue::InvalidValue {
                        key,
                        value,
                        fallback: None,
                        is_warning,
                    });
                }
            }
        }
    }

    issues
}

/// Whether a failed slicer run failed parameter validation and is eligible for
/// a single sanitized retry.
pub fn is_param_validation_failure(exit_code: Option<i64>, output: &str) -> bool {
    if exit_code == Some(-18) || output.contains("Param values in 3mf/config error") {
        return true;
    }
    parse_slicer_issues(output).iter().any(|issue| {
        matches!(
            issue,
            SlicerIssue::OutOfRange { .. }
                | SlicerIssue::UnknownKey { .. }
                | SlicerIssue::InvalidValue {
                    is_warning: false,
                    ..
                }
        )
    })
}

/// Apply targeted fixes from `issues` to `map`, returning true if anything changed
/// or was overridden.
pub fn apply_issue_fixes_to_map(
    engine: EngineId,
    issues: &[SlicerIssue],
    map: &mut Map<String, Value>,
    insert_missing_overrides: bool,
    repairs: &mut Vec<SettingRepair>,
) -> bool {
    let mut changed = false;
    for issue in issues {
        match issue {
            SlicerIssue::OutOfRange {
                key,
                value,
                min,
                max,
            } if min <= max => {
                if clamp_key_in_map(map, key, *min, *max, "", repairs) {
                    changed = true;
                } else if insert_missing_overrides && !map.contains_key(key) {
                    if let Ok(parsed) = value.parse::<f64>() {
                        let clamped = plain(parsed.clamp(*min, *max));
                        let inserted = if key == "retraction_distances_when_cut" {
                            json!([clamped.clone()])
                        } else {
                            json!(clamped.clone())
                        };
                        map.insert(key.clone(), inserted);
                        let (label, unit) = setting_label_and_unit(key);
                        record_repair(
                            repairs,
                            SettingRepair {
                                key: key.clone(),
                                label,
                                old_value: value.clone(),
                                new_value: format_with_unit(&clamped, unit),
                                reason: format!(
                                    "clamped to slicer CLI range [{}..{}]",
                                    plain(*min),
                                    plain(*max)
                                ),
                            },
                        );
                        changed = true;
                    }
                }
            }
            SlicerIssue::InvalidValue {
                key,
                value,
                fallback,
                ..
            } => {
                let replacement = fallback.as_deref().or_else(|| known_fallback(engine, key));
                if let Some(rep) = replacement {
                    if map.contains_key(key) || insert_missing_overrides {
                        map.insert(key.clone(), json!(rep));
                        let (label, _) = setting_label_and_unit(key);
                        record_repair(
                            repairs,
                            SettingRepair {
                                key: key.clone(),
                                label,
                                old_value: value.clone(),
                                new_value: rep.into(),
                                reason: format!("replaced unsupported option with {rep}"),
                            },
                        );
                        changed = true;
                    }
                } else if map.remove(key).is_some() {
                    let (label, _) = setting_label_and_unit(key);
                    record_repair(
                        repairs,
                        SettingRepair {
                            key: key.clone(),
                            label,
                            old_value: value.clone(),
                            new_value: String::new(),
                            reason: "removed invalid setting so slicer uses its default".into(),
                        },
                    );
                    changed = true;
                }
            }
            SlicerIssue::UnknownKey { key } => {
                if let Some(removed) = map.remove(key) {
                    let (label, _) = setting_label_and_unit(key);
                    record_repair(
                        repairs,
                        SettingRepair {
                            key: key.clone(),
                            label,
                            old_value: value_summary(Some(&removed)),
                            new_value: String::new(),
                            reason: "removed setting unsupported by slicer".into(),
                        },
                    );
                    changed = true;
                }
            }
            _ => {}
        }
    }
    changed
}

fn known_fallback(engine: EngineId, key: &str) -> Option<&'static str> {
    ENUM_RULES
        .iter()
        .find(|r| r.key == key && r.engines.contains(&engine))
        .map(|r| r.fallback)
        .or_else(|| {
            for spec in SETTINGS {
                if spec.profile_key() == Some(key) {
                    if let SettingKind::Choice(choices) = spec.kind {
                        return choices.first().map(|(_, _, raw)| *raw);
                    }
                }
            }
            None
        })
}

fn allowed_choices_text(key: &str) -> Option<String> {
    for spec in SETTINGS {
        if spec.profile_key() == Some(key) {
            if let SettingKind::Choice(choices) = spec.kind {
                let vals: Vec<&str> = choices.iter().map(|(_, _, raw)| *raw).collect();
                if !vals.is_empty() {
                    return Some(vals.join(", "));
                }
            }
        }
    }
    match key {
        "filament_map_mode" => Some("Auto For Flush".into()),
        "curr_bed_type" => {
            Some("Cool Plate, Engineering Plate, High Temp Plate, Textured PEI Plate".into())
        }
        _ => None,
    }
}

/// Build a plain-words explanation for a failed slice when a specific setting or
/// custom-G-code failure can be identified, otherwise fall back to `error.from_engine`.
pub fn format_readable_error(
    engine_name: &str,
    error: &SliceError,
    raw_output: Option<&str>,
) -> String {
    let base = error.from_engine(engine_name);
    let combined = match raw_output {
        Some(raw) if !raw.trim().is_empty() => format!("{raw}\n{base}"),
        _ => base.clone(),
    };
    let fatal: Vec<SlicerIssue> = parse_slicer_issues(&combined)
        .into_iter()
        .filter(|issue| {
            !matches!(
                issue,
                SlicerIssue::InvalidValue {
                    is_warning: true,
                    ..
                }
            )
        })
        .collect();

    let mut sentences = Vec::new();
    for issue in fatal {
        match issue {
            SlicerIssue::OutOfRange {
                key,
                value,
                min,
                max,
            } => {
                let (label, unit) = setting_label_and_unit(&key);
                let shown_val = format_with_unit(&value, unit);
                let range_end = format_with_unit(&plain(max), unit);
                sentences.push(format!(
                    "The slicer rejected '{label}' = {shown_val}. It allows {} to {range_end}.",
                    plain(min)
                ));
            }
            SlicerIssue::InvalidValue { key, value, .. } => {
                let (label, _) = setting_label_and_unit(&key);
                if let Some(allowed) = allowed_choices_text(&key) {
                    sentences.push(format!(
                        "The slicer rejected '{label}' = {value}. It allows {allowed}."
                    ));
                } else {
                    sentences.push(format!("The slicer rejected '{label}' = {value}."));
                }
            }
            SlicerIssue::UnknownKey { key } => {
                let (label, _) = setting_label_and_unit(&key);
                sentences.push(format!(
                    "The slicer does not recognize setting '{label}' ({key})."
                ));
            }
            SlicerIssue::CustomGcode {
                key,
                line,
                reason,
                snippet,
            } => {
                let (label, _) = setting_label_and_unit(&key);
                let where_at = line.map_or_else(String::new, |n| format!(" at line {n}"));
                let detail = match snippet {
                    Some(code) => format!("{reason} — {code}"),
                    None => reason,
                };
                sentences.push(format!(
                    "The slicer rejected custom G-code in '{label}'{where_at}: {detail}."
                ));
            }
        }
    }

    sentences.dedup();
    if sentences.is_empty() {
        base
    } else {
        sentences.join(" ")
    }
}
