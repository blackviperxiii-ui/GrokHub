//! Pack bare G-code into a `.gcode.3mf`: the project it was sliced from, the
//! G-code of each plate, and `Metadata/slice_info.config` with its estimates.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use quick_xml::escape::escape;
use serde_json::{Map, Value};

use super::super::estimates::Comments;
use super::super::painted::{broken, open, read_named};
use super::super::profiles::ResolvedProfiles;
use super::job::colors;
use super::settings::{plain, text};
use super::SliceError;

/// What the job knows about one filament.
struct Filament {
    material: String,
    color: String,
    nozzle: String,
    notes: Option<String>,
    /// Grams in a millimetre.
    weight: Option<f64>,
    /// Cost of a kilogram.
    cost: Option<f64>,
}

fn filaments(profiles: &ResolvedProfiles, settings: Option<&Map<String, Value>>) -> Vec<Filament> {
    let colors = colors(profiles, settings);
    let profiles = profiles.filaments.iter().zip(colors);
    profiles
        .map(|(profile, color)| {
            let get = |key| text(profile, key);
            let number = |key| get(key)?.parse::<f64>().ok();
            Filament {
                material: get("filament_type").unwrap_or_default(),
                color,
                nozzle: get("nozzle_temperature").unwrap_or_default(),
                notes: get("filament_notes"),
                weight: number("filament_density").map(|density| {
                    let radius = number("filament_diameter").unwrap_or(1.75) / 2.0;
                    std::f64::consts::PI * radius * radius * density / 1000.0
                }),
                cost: number("filament_cost").filter(|c| *c > 0.0),
            }
        })
        .collect()
}

/// The settings of the project, if it has any.
fn settings(project: &[u8]) -> Option<Map<String, Value>> {
    let mut archive = open(project).ok()?;
    let mut budget = 64 * 1024 * 1024;
    let text = read_named(
        &mut archive,
        "Metadata/project_settings.config",
        &mut budget,
    )
    .ok()??;
    serde_json::from_str(&text).ok()
}

fn list<T>(items: &[T], separator: &str, of: impl Fn(&T) -> String) -> String {
    items.iter().map(of).collect::<Vec<_>>().join(separator)
}

/// Comments for what the engine left out, in the words Print Lab and the
/// printers' own software read.
fn missing_comments(gcode: &[u8], found: &Comments, filaments: &[Filament]) -> String {
    let says = |key: &str| {
        let line = format!("\n; {key} =");
        gcode
            .windows(line.len())
            .any(|w| w.eq_ignore_ascii_case(line.as_bytes()))
    };
    let mut out = String::from("\n");
    let mut say = |key: &str, value: String| {
        if !value.is_empty() && !says(key) {
            let _ = writeln!(out, "; {key} = {value}");
        }
    };
    let lengths = &found.millimetres;
    say(
        "filament used [mm]",
        list(lengths, ", ", |mm| format!("{mm:.2}")),
    );
    let grams = grams(found, filaments);
    say(
        "filament used [g]",
        list(&grams, ", ", |g| format!("{g:.2}")),
    );
    if found.cost.is_none() {
        let costs: Option<Vec<f64>> = grams
            .iter()
            .zip(filaments)
            .map(|(g, f)| Some(g * f.cost? / 1000.0))
            .collect();
        say(
            "filament cost",
            list(&costs.unwrap_or_default(), ", ", |c| format!("{c:.2}")),
        );
    }
    if let Some(layers) = found.layers {
        say("total layers count", layers.to_string());
    }
    if let Some(seconds) = found.time_s {
        say("estimated printing time (normal mode)", clock(seconds));
    }
    say(
        "filament_type",
        list(filaments, ";", |f| f.material.clone()),
    );
    say("filament_colour", list(filaments, ";", |f| f.color.clone()));
    say(
        "nozzle_temperature",
        list(filaments, ",", |f| f.nozzle.clone()),
    );
    if filaments.iter().any(|f| f.notes.is_some()) {
        say(
            "filament_notes",
            list(filaments, ";", |f| {
                format!("\"{}\"", f.notes.as_deref().unwrap_or(""))
            }),
        );
    }
    out
}

fn grams(found: &Comments, filaments: &[Filament]) -> Vec<f64> {
    if !found.grams.is_empty() {
        return found.grams.clone();
    }
    let weights = found.millimetres.iter().zip(filaments);
    weights
        .map(|(mm, f)| Some(mm * f.weight?))
        .collect::<Option<_>>()
        .unwrap_or_default()
}

/// `1h 2m 3s`.
fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    let mut out = String::new();
    for (unit, value) in [("d", s / 86_400), ("h", s / 3600 % 24), ("m", s / 60 % 60)] {
        if value > 0 || !out.is_empty() {
            let _ = write!(out, "{value}{unit} ");
        }
    }
    let _ = write!(out, "{}s", s % 60);
    out
}

fn slice_info(plates: &BTreeMap<u32, Comments>, filaments: &[Filament]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    for (plate, found) in plates {
        let grams = grams(found, filaments);
        let _ = writeln!(
            out,
            "  <plate>\n    <metadata key=\"index\" value=\"{plate}\"/>"
        );
        if let Some(seconds) = found.time_s {
            let _ = writeln!(
                out,
                "    <metadata key=\"prediction\" value=\"{}\"/>",
                seconds.round()
            );
        }
        if !grams.is_empty() {
            let total: f64 = grams.iter().sum();
            let _ = writeln!(out, "    <metadata key=\"weight\" value=\"{total:.2}\"/>");
        }
        for (n, (mm, filament)) in found.millimetres.iter().zip(filaments).enumerate() {
            if *mm <= 0.0 {
                continue;
            }
            let _ = writeln!(
                out,
                "    <filament id=\"{}\" type=\"{}\" color=\"{}\" used_m=\"{}\" used_g=\"{}\"/>",
                n + 1,
                escape(filament.material.as_str()),
                escape(filament.color.as_str()),
                plain((mm / 10.0).round() / 100.0),
                grams.get(n).map_or("0".into(), |g| format!("{g:.2}")),
            );
        }
        out.push_str("  </plate>\n");
    }
    out.push_str("</config>\n");
    out
}

/// The plate a file such as `plate_2.gcode` is for.
fn plate_number(name: &str) -> Option<u32> {
    name.strip_prefix("plate_")?
        .strip_suffix(".gcode")?
        .parse()
        .ok()
}

/// G-code or estimates left by an earlier slice.
fn from_a_slice(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "metadata/slice_info.config"
        || (lower.starts_with("metadata/plate_")
            && (lower.ends_with(".gcode") || lower.ends_with(".gcode.md5")))
}

/// Write `bytes` to `path` through a sibling temp file, then rename.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "the packed 3mf needs a file name".to_string())?;
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    let mut renamed = fs::rename(&tmp, path);
    for _ in 0..5 {
        if renamed.is_ok() || !cfg!(windows) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        renamed = fs::rename(&tmp, path);
    }
    renamed.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Pack every `plate_<n>.gcode` in `from`, with the project they came from.
pub(super) fn pack(
    project: &[u8],
    from: &Path,
    profiles: &ResolvedProfiles,
    output: &Path,
) -> Result<(), SliceError> {
    let fail = |e: String| SliceError::InvalidOutput(e);
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(from)
        .map_err(|e| fail(e.to_string()))?
        .flatten()
    {
        if let Some(plate) = entry.file_name().to_str().and_then(plate_number) {
            files.insert(plate, entry.path());
        }
    }
    if files.is_empty() {
        return Err(SliceError::MissingOutput(from.join("plate_1.gcode")));
    }
    let filaments = filaments(profiles, settings(project).as_ref());
    let write = || -> Result<(), String> {
        let mut archive = open(project)?;
        let mut sliced = false;
        for i in 0..archive.len() {
            let file = archive.by_index_raw(i).map_err(broken)?;
            if from_a_slice(&file.name().map_err(broken)?) {
                sliced = true;
                break;
            }
        }
        let options = zip::write::SimpleFileOptions::default();
        let mut out = if sliced {
            let mut rebuilt = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for i in 0..archive.len() {
                let file = archive.by_index_raw(i).map_err(broken)?;
                let name = file.name().map_err(broken)?.into_owned();
                if from_a_slice(&name) {
                    continue;
                }
                rebuilt.raw_copy_file(file).map_err(broken)?;
            }
            zip::ZipWriter::new_append(Cursor::new(rebuilt.finish().map_err(broken)?.into_inner()))
                .map_err(broken)?
        } else {
            zip::ZipWriter::new_append(Cursor::new(project.to_vec())).map_err(broken)?
        };
        let mut plates = BTreeMap::new();
        for (plate, path) in &files {
            let gcode = fs::read(path).map_err(|e| e.to_string())?;
            let found = Comments::read(&gcode);
            out.start_file(format!("Metadata/plate_{plate}.gcode"), options)
                .map_err(broken)?;
            out.write_all(&gcode).map_err(broken)?;
            let missing = missing_comments(&gcode, &found, &filaments);
            out.write_all(missing.as_bytes()).map_err(broken)?;
            plates.insert(*plate, found);
        }
        out.start_file("Metadata/slice_info.config", options)
            .map_err(broken)?;
        out.write_all(slice_info(&plates, &filaments).as_bytes())
            .map_err(broken)?;
        let bytes = out.finish().map_err(broken)?.into_inner();
        write_atomic(output, &bytes)
    };
    write().map_err(fail)
}
