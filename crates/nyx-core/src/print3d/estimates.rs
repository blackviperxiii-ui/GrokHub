//! What a sliced file says printing it takes: time, layers, cost, and the
//! weight and length of each filament. Every engine writes these as G-code
//! comments with its own wording; the Bambu family also writes them to
//! `Metadata/slice_info.config`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use quick_xml::events::Event;
use serde::Serialize;

/// Estimates for one sliced plate. Missing estimates stay `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PlateEstimate {
    pub plate: u32,
    pub prediction_s: Option<f64>,
    pub layers: Option<u32>,
    /// In the currency the filament presets state their price in.
    pub cost: Option<f64>,
    pub filaments: Vec<crate::creality::ToolNeed>,
    /// Millimetres of filament, by 0-based tool.
    pub lengths_mm: BTreeMap<u8, f64>,
}

fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

/// `1d 2h 3m 4s` or `12m 5s`, as slicers write it in G-code comments.
fn duration_seconds(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for part in text.split_whitespace() {
        let unit = part.chars().last()?;
        let scale = match unit {
            'd' => 86400.0,
            'h' => 3600.0,
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        total += number(&part[..part.len() - unit.len_utf8()])? * scale;
        any = true;
    }
    any.then_some(total)
}

/// One number per tool: `7628.11, 6544.46`, or `3.56,1.71`.
fn per_tool(text: &str) -> Vec<f64> {
    text.split([',', ';']).map_while(number).collect()
}

/// What the comments of one plate's G-code state.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Comments {
    pub time_s: Option<f64>,
    pub layers: Option<u32>,
    pub cost: Option<f64>,
    pub grams: Vec<f64>,
    pub millimetres: Vec<f64>,
}

impl Comments {
    pub(super) fn read(gcode: &[u8]) -> Self {
        let mut found = Self::default();
        let mut tool_costs = Vec::new();
        let mut layer_changes = 0;
        for line in gcode.split(|b| *b == b'\n') {
            if line.first() != Some(&b';') {
                continue;
            }
            let line = String::from_utf8_lossy(line);
            let comment = line[1..].trim();
            // PrusaSlicer counts no layers; it marks where each one starts.
            if comment == "LAYER_CHANGE" {
                layer_changes += 1;
            }
            if let Some((_, rest)) = comment.split_once("total estimated time:") {
                let text = rest.split(';').next().unwrap_or_default();
                found.time_s = duration_seconds(text).or(found.time_s);
                continue;
            }
            let Some((key, value)) = comment.split_once(['=', ':']) else {
                continue;
            };
            match key.trim() {
                "estimated printing time (normal mode)" => {
                    found.time_s = duration_seconds(value).or(found.time_s);
                }
                // CuraEngine writes seconds.
                "TIME" => found.time_s = number(value).or(found.time_s),
                "total layers count" | "total layer number" | "LAYER_COUNT" => {
                    found.layers = value.trim().parse().ok().or(found.layers);
                }
                "filament used [g]" | "total filament weight [g]" => {
                    found.grams = per_tool(value);
                }
                "filament used [mm]" | "total filament length [mm]" => {
                    found.millimetres = per_tool(value);
                }
                // CuraEngine writes metres: `0.74079m`.
                "Filament used" => {
                    found.millimetres = value
                        .split(',')
                        .map_while(|v| number(v.trim().strip_suffix('m')?))
                        .map(|m| m * 1000.0)
                        .collect();
                }
                "filament cost" => tool_costs = per_tool(value),
                "total filament cost" => found.cost = number(value),
                _ => {}
            }
        }
        if found.layers.is_none() && layer_changes > 0 {
            found.layers = Some(layer_changes);
        }
        if found.cost.is_none() && !tool_costs.is_empty() {
            found.cost = Some(tool_costs.iter().sum());
        }
        found
    }
}

/// Read predicted time and per-filament weight from a sliced 3MF.
pub fn read_estimates(path: &Path) -> Result<Vec<PlateEstimate>, String> {
    const LIMIT: u64 = 1024 * 1024 * 1024;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut plates: BTreeMap<u32, PlateEstimate> = BTreeMap::new();
    let mut gcodes = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        let lower = name.to_ascii_lowercase();
        if let Some(n) = lower
            .strip_prefix("metadata/plate_")
            .and_then(|s| s.strip_suffix(".gcode"))
            .and_then(|s| s.parse::<u32>().ok())
        {
            gcodes.push((n, name));
        }
    }
    let mut budget = LIMIT;
    for (plate, name) in gcodes {
        let entry = archive.by_name(&name).map_err(|e| e.to_string())?;
        if entry.size() > budget {
            return Err("The sliced G-code is too large to read its estimates.".into());
        }
        budget -= entry.size();
        let mut bytes = Vec::new();
        entry
            .take(LIMIT)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let comments = Comments::read(&bytes);
        let facts =
            crate::creality::JobFacts::from_gcode(bytes.as_slice()).map_err(|e| e.to_string())?;
        let mut filaments = facts.map(|f| f.tools).unwrap_or_default();
        let mut lengths_mm = BTreeMap::new();
        for filament in &mut filaments {
            let tool = usize::from(filament.tool);
            if filament.grams.is_none() {
                filament.grams = comments.grams.get(tool).map(|g| *g as f32);
            }
            if let Some(mm) = comments.millimetres.get(tool) {
                lengths_mm.insert(filament.tool, *mm);
            }
        }
        plates.insert(
            plate,
            PlateEstimate {
                plate,
                prediction_s: comments.time_s,
                layers: comments.layers,
                cost: comments.cost,
                filaments,
                lengths_mm,
            },
        );
    }

    let info = match archive.by_name("Metadata/slice_info.config") {
        Ok(entry) => {
            let mut xml = String::new();
            entry
                .take(4 * 1024 * 1024 + 1)
                .read_to_string(&mut xml)
                .map_err(|e| e.to_string())?;
            if xml.len() > 4 * 1024 * 1024 {
                return Err("The slice information is too large.".into());
            }
            Some(xml)
        }
        Err(zip::result::ZipError::FileNotFound) => None,
        Err(e) => return Err(e.to_string()),
    };
    if let Some(xml) = info {
        let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
        let mut current: Option<PlateEstimate> = None;
        loop {
            let event = reader.read_event().map_err(|e| e.to_string())?;
            match &event {
                Event::Start(tag) if tag.local_name().as_ref() == "plate" => {
                    current = Some(PlateEstimate::default());
                }
                Event::Start(tag) | Event::Empty(tag) => {
                    if let Some(plate) = current.as_mut() {
                        let get = |key: &str| -> Result<Option<String>, String> {
                            super::painted::attr(tag, key).map(|v| {
                                v.map(|s| {
                                    quick_xml::escape::unescape(&s)
                                        .map_or_else(|_| s.to_string(), Into::into)
                                })
                            })
                        };
                        match tag.local_name().as_ref() {
                            "metadata" => {
                                let value = get("value")?.unwrap_or_default();
                                match get("key")?.as_deref() {
                                    Some("index") => plate.plate = value.parse().unwrap_or(0),
                                    Some("prediction") => plate.prediction_s = number(&value),
                                    _ => {}
                                }
                            }
                            "filament" => {
                                let id = get("id")?
                                    .and_then(|s| s.parse::<u8>().ok())
                                    .filter(|id| *id > 0);
                                if let Some(id) = id {
                                    if let Some(m) = get("used_m")?.and_then(|s| number(&s)) {
                                        plate.lengths_mm.insert(id - 1, m * 1000.0);
                                    }
                                    plate.filaments.push(crate::creality::ToolNeed {
                                        tool: id - 1,
                                        material: get("type")?,
                                        color: get("color")?,
                                        grams: get("used_g")?
                                            .and_then(|s| number(&s))
                                            .map(|g| g as f32),
                                        nozzle_temp: None,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Event::End(tag) if tag.local_name().as_ref() == "plate" => {
                    if let Some(info) = current.take() {
                        // Only plates that actually contain G-code were sliced.
                        if let Some(plate) = plates.get_mut(&info.plate) {
                            if info.prediction_s.is_some() {
                                plate.prediction_s = info.prediction_s;
                            }
                            if !info.filaments.is_empty() {
                                plate.filaments = info.filaments;
                                // The G-code's own lengths have more digits.
                                for (tool, mm) in info.lengths_mm {
                                    plate.lengths_mm.entry(tool).or_insert(mm);
                                }
                            }
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    Ok(plates.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The estimate comments of real files, one per engine family.
    #[test]
    fn every_engines_comments_give_time_layers_weight_length_and_cost() {
        let creality = "; HEADER_BLOCK_START\n; total layer number: 100\nG1 X1\n\
            ; filament used [mm] = 7628.11, 6544.46\n; filament used [cm3] = 18.35, 15.74\n\
            ; filament used [g] = 22.75, 19.68\n; filament cost = 0.46, 0.39\n\
            ; total filament used [g] = 42.43\n; total filament cost = 0.85\n\
            ; total layers count = 100\n; estimated printing time (normal mode) = 3h 42m 18s\n";
        let bambu = "; model printing time: 10m 1s; total estimated time: 10m 54s\n\
            ; total layer number: 80\n; total filament length [mm] : 1193.20,573.10\n\
            ; total filament volume [cm^3] : 2870.03,1378.47\n\
            ; total filament weight [g] : 3.56,1.71\n";
        let prusa = ";LAYER_CHANGE\n;Z:0.2\n;LAYER_CHANGE\n;Z:0.4\n\
            ; filament used [mm] = 1218.89\n; filament used [g] = 3.64\n; filament cost = 0.07\n\
            ; estimated printing time (normal mode) = 1d 2h 3m 4s\n\
            ; estimated printing time (silent mode) = 9d 0h 0m 0s\n";
        let cura = ";FLAVOR:Marlin\n;TIME:1605\n;Filament used: 0.5m\n;LAYER_COUNT:100\n";
        let read = |text: &str| Comments::read(text.as_bytes());
        let want = |time_s, layers, cost, grams: &[f64], mm: &[f64]| Comments {
            time_s: Some(time_s),
            layers: Some(layers),
            cost,
            grams: grams.to_vec(),
            millimetres: mm.to_vec(),
        };
        assert_eq!(
            read(creality),
            want(
                13338.0,
                100,
                Some(0.85),
                &[22.75, 19.68],
                &[7628.11, 6544.46]
            )
        );
        // Creality Print 8.0 keeps the same estimate comments and names itself
        // in the generated-by line.
        let creality_8 = "; generated by Creality_Print V8.0.0.7738 on 2026-12-30\n\
            ; filament used [mm] = 1000.00, 250.50\n; filament used [g] = 3.00, 0.75\n\
            ; total filament cost = 0.12\n; total layers count = 42\n\
            ; estimated printing time (normal mode) = 12m 5s\n";
        assert_eq!(
            read(creality_8),
            want(725.0, 42, Some(0.12), &[3.0, 0.75], &[1000.0, 250.5])
        );
        assert_eq!(
            read(bambu),
            want(654.0, 80, None, &[3.56, 1.71], &[1193.2, 573.1])
        );
        assert_eq!(
            read(prusa),
            want(93784.0, 2, Some(0.07), &[3.64], &[1218.89])
        );
        assert_eq!(read(cura), want(1605.0, 100, None, &[], &[500.0]));
        assert_eq!(read("G1 X1\n; nothing = here\n"), Comments::default());
    }
}
