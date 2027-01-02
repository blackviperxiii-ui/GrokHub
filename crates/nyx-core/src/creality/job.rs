//! What a sliced file needs: which tools it uses, and each one's material,
//! color, weight and nozzle temperature.

use std::collections::BTreeSet;
use std::io::{self, BufRead};

use serde::Serialize;
use serde_json::Value;

use super::cfs::color;
use super::telemetry::num;

/// One slicer filament the job really uses.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ToolNeed {
    /// The slicer's filament number, from 0.
    pub tool: u8,
    pub material: Option<String>,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// Model, supports and wipe tower together.
    pub grams: Option<f32>,
    pub nozzle_temp: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct JobFacts {
    /// Never empty.
    pub tools: Vec<ToolNeed>,
    /// The file's size, to tell it from another file of the same name.
    pub bytes: Option<u64>,
    /// Sliced with a pressure advance the person measured. Calibration
    /// would replace it, so the print skips calibration.
    pub manual_pa: bool,
    /// The printer model the file was sliced for, as the slicer names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printer_model: Option<String>,
}

/// The filament note that marks a measured pressure advance in a sliced file.
pub const MANUAL_PA_NOTE: &str = "manual pressure advance";

/// A slicer's per-filament lists, before the used ones are picked out.
#[derive(Default)]
struct Lists {
    materials: Vec<String>,
    colors: Vec<String>,
    grams: Vec<f32>,
    temps: Vec<f32>,
    notes: Vec<String>,
    printer_model: Option<String>,
}

impl JobFacts {
    /// Read the comments OrcaSlicer, Creality Print and PrusaSlicer leave,
    /// and the tool changes. `None` when the file names no material.
    pub fn from_gcode(mut file: impl BufRead) -> io::Result<Option<Self>> {
        let mut lists = Lists::default();
        let mut used = BTreeSet::new();
        let (mut raw, mut bytes) = (Vec::new(), 0u64);
        loop {
            raw.clear();
            let n = file.read_until(b'\n', &mut raw)?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            match raw.first() {
                Some(b'T') => {
                    let line = String::from_utf8_lossy(&raw);
                    let tool = line.split(';').next().unwrap_or("").trim();
                    if let Ok(tool) = tool[1..].parse::<u8>() {
                        used.insert(tool);
                    }
                }
                Some(b';') => {
                    let line = String::from_utf8_lossy(&raw);
                    if let Some((key, value)) = line[1..].split_once('=') {
                        lists.note(key.trim(), value.trim());
                    }
                }
                _ => {}
            }
        }
        Ok(lists.facts(used, Some(bytes)))
    }

    /// Whether a printer's reading of one filament fits this file. It may
    /// sum up several filaments of one material, and then only the weight
    /// shows that it means this file.
    pub(super) fn like(&self, theirs: &Self) -> bool {
        let [their] = &theirs.tools[..] else {
            return self.tools.len() == theirs.tools.len();
        };
        let ours: Option<f32> = self.tools.iter().map(|t| t.grams).sum();
        let near = match (ours, their.grams) {
            (Some(a), Some(b)) => (a - b).abs() <= 1.0,
            _ => self.tools.len() == 1,
        };
        near && self.tools.iter().all(|t| t.material == their.material)
    }

    /// Moonraker's own reading of the file.
    pub(super) fn from_moonraker(meta: &Value) -> Option<Self> {
        let mut lists = Lists::default();
        if let Some(types) = meta.get("filament_type").and_then(Value::as_str) {
            lists.note("filament_type", types);
        }
        let list = |key: &str| meta.get(key).and_then(Value::as_array);
        for c in list("filament_colors").into_iter().flatten() {
            lists.colors.push(c.as_str().unwrap_or("").to_string());
        }
        lists.grams = match list("filament_weights") {
            Some(all) => all.iter().filter_map(num).map(|g| g as f32).collect(),
            None => meta
                .get("filament_weight_total")
                .and_then(num)
                .map(|g| vec![g as f32])
                .unwrap_or_default(),
        };
        if let Some(t) = meta.get("first_layer_extr_temp").and_then(num) {
            lists.temps = vec![t as f32];
        }
        let used = list("referenced_tools")
            .into_iter()
            .flatten()
            .filter_map(|t| u8::try_from(t.as_u64()?).ok())
            .collect();
        lists.facts(used, meta.get("size").and_then(Value::as_u64))
    }

    /// A stock printer's file listing. It does not say which tools a job of
    /// several materials uses, so only a job of one is read.
    pub(super) fn from_listing(entry: &Value) -> Option<Self> {
        let text = |key: &str| {
            let v = entry.get(key)?.as_str()?.trim();
            (!v.is_empty() && !v.contains([';', ','])).then(|| v.to_string())
        };
        Some(Self {
            tools: vec![ToolNeed {
                tool: 0,
                material: Some(text("material")?),
                color: text("materialColors").and_then(|c| color(&c)),
                grams: text("filamentWeight")
                    .and_then(|g| g.parse().ok())
                    .filter(|g: &f32| g.is_finite()),
                nozzle_temp: None,
            }],
            bytes: None,
            manual_pa: false,
            printer_model: None,
        })
    }
}

fn indexed_f32(value: &str) -> Vec<f32> {
    let mut pairs: Vec<(u8, f32)> = Vec::new();
    for part in value.split(';') {
        let Some((idx, raw)) = part.split_once(':') else {
            continue;
        };
        let Ok(tool) = idx.trim().parse::<u8>() else {
            continue;
        };
        let Ok(n) = raw.trim().parse::<f32>() else {
            continue;
        };
        if n.is_finite() {
            pairs.push((tool, n));
        }
    }
    if pairs.is_empty() {
        return Vec::new();
    }
    let max = pairs.iter().map(|(t, _)| *t).max().unwrap_or(0);
    let mut out = vec![0.0; usize::from(max) + 1];
    for (tool, n) in pairs {
        out[usize::from(tool)] = n;
    }
    out
}

fn indexed_words(value: &str) -> Vec<String> {
    let mut pairs: Vec<(u8, String)> = Vec::new();
    for part in value.split(';') {
        let Some((idx, raw)) = part.split_once(':') else {
            continue;
        };
        let Ok(tool) = idx.trim().parse::<u8>() else {
            continue;
        };
        let word = raw.trim().trim_matches('"');
        if !word.is_empty() {
            pairs.push((tool, word.to_string()));
        }
    }
    if pairs.is_empty() {
        return Vec::new();
    }
    let max = pairs.iter().map(|(t, _)| *t).max().unwrap_or(0);
    let mut out = vec![String::new(); usize::from(max) + 1];
    for (tool, word) in pairs {
        out[usize::from(tool)] = word;
    }
    out
}

impl Lists {
    fn note(&mut self, key: &str, value: &str) {
        let numbers = || {
            value
                .split([',', ';'])
                .filter_map(|v| v.trim().parse::<f32>().ok())
                .filter(|n| n.is_finite())
                .collect::<Vec<_>>()
        };
        let words = || {
            value
                .split(';')
                .map(|v| v.trim().trim_matches('"').to_string())
                .collect::<Vec<_>>()
        };
        match key {
            "filament_type" => self.materials = words(),
            "filament_colour" => self.colors = words(),
            "filament used [g]" => self.grams = numbers(),
            "nozzle_temperature" => self.temps = numbers(),
            "filament_notes" => self.notes = words(),
            "printer_model" => {
                let model = value.trim_matches('"').trim();
                self.printer_model = (!model.is_empty()).then(|| model.to_string());
            }
            // Creality Print 8.0 per-slot indexes: `0:8.11;1:7.81`.
            "filament_used_g_idx" if self.grams.is_empty() => {
                self.grams = indexed_f32(value);
            }
            "filament_type_idx" if self.materials.iter().all(String::is_empty) => {
                self.materials = indexed_words(value);
            }
            "filament_colour_idx" | "filament_color_idx" if self.colors.is_empty() => {
                self.colors = indexed_words(value);
            }
            _ => {}
        }
    }

    fn facts(mut self, mut used: BTreeSet<u8>, bytes: Option<u64>) -> Option<JobFacts> {
        if self.materials.iter().all(String::is_empty) {
            return None;
        }
        // A file with no tool change prints with its first filament.
        if used.is_empty() {
            used.insert(0);
        }
        // Bambu Studio puts commas between the notes, with no quotes.
        if let [all] = &self.notes[..] {
            let each: Vec<_> = all.split(',').map(|n| n.trim().to_string()).collect();
            if each.len() == self.materials.len() {
                self.notes = each;
            }
        }
        let manual_pa = used.iter().any(|&t| {
            self.notes
                .get(usize::from(t))
                .is_some_and(|n| n == MANUAL_PA_NOTE)
        });
        let tools = used
            .iter()
            .enumerate()
            .map(|(nth, &tool)| {
                let at = usize::from(tool);
                // Weights come one per filament, or one per used filament.
                let grams = if self.grams.len() == self.materials.len() {
                    self.grams.get(at)
                } else if self.grams.len() == used.len() {
                    self.grams.get(nth)
                } else {
                    None
                };
                let temp = self
                    .temps
                    .get(at)
                    .or(self.temps.first().filter(|_| self.temps.len() == 1));
                ToolNeed {
                    tool,
                    material: self.materials.get(at).filter(|m| !m.is_empty()).cloned(),
                    color: self.colors.get(at).and_then(|c| color(c)),
                    grams: grams.copied(),
                    nozzle_temp: temp.copied(),
                }
            })
            .collect();
        Some(JobFacts {
            tools,
            bytes,
            manual_pa,
            printer_model: self.printer_model,
        })
    }
}
