//! Opt-in low-filament heads-up before a print starts.
//!
//! Creality Print 8.0.0.7738 does not write remaining-spool lines into G-code,
//! so this always compares the filament ledger to the slice's per-slot need
//! (`LowFilamentSource::Ledger`).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tauri::State;

use nyx_core::print3d::{low_filament_from_ledger, LowFilamentNotice, LowFilamentSource};
use nyx_core::print_ledger::{self, Ledger, SlotAt};

use super::notice::PrintNotice;
use super::require_print_lab;
use super::send::{SendPrepareRequest, SlotMappingInput};
use crate::ShellState;

pub const PREFS_FILE: &str = "print-lab-low-filament.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LowFilamentPrefs {
    /// Heads-up before print start when a mapped spool looks short.
    pub enabled: bool,
    /// Yes/No opt-in was answered (Settings toggle or the notice).
    pub answered: bool,
}

impl Default for LowFilamentPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            answered: false,
        }
    }
}

fn prefs_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(PREFS_FILE)
}

pub fn load_prefs(config_dir: &Path) -> LowFilamentPrefs {
    let Ok(bytes) = fs::read(prefs_path(config_dir)) else {
        return LowFilamentPrefs::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save_prefs(config_dir: &Path, prefs: LowFilamentPrefs) -> Result<LowFilamentPrefs, String> {
    let path = prefs_path(config_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&prefs).map_err(|e| e.to_string())?;
    fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(prefs)
}

/// Remaining grams on the ledger spool mapped to each slicer tool.
fn remaining_for_tools(
    ledger: &Ledger,
    printer: &str,
    mappings: &[SlotMappingInput],
) -> Vec<(u8, f32)> {
    let mut out = Vec::new();
    for mapping in mappings {
        let Some(slot) = mapping.slot.as_ref() else {
            continue;
        };
        let at = SlotAt {
            box_id: slot.box_id,
            slot_id: slot.slot_id,
        };
        let Some(spool) = ledger.spools.iter().find(|s| {
            s.printer.eq_ignore_ascii_case(printer.trim()) && s.slot == Some(at)
        }) else {
            continue;
        };
        out.push((mapping.tool, spool.grams));
    }
    out
}

fn needs_from_job(job: &nyx_core::creality::JobFacts) -> Vec<(u8, f32)> {
    job.tools
        .iter()
        .filter_map(|t| Some((t.tool, t.grams.filter(|g| g.is_finite() && *g > 0.0)?)))
        .collect()
}

/// Build the heads-up when the feature is enabled and a mapped spool is short.
pub fn heads_up(
    config_dir: &Path,
    request: &SendPrepareRequest,
    job: Option<&nyx_core::creality::JobFacts>,
) -> Option<LowFilamentNotice> {
    let prefs = load_prefs(config_dir);
    if !prefs.enabled {
        return None;
    }
    let job = job?;
    let needs = needs_from_job(job);
    if needs.is_empty() {
        return None;
    }
    let ledger = print_ledger::load(config_dir).ok()?;
    let remaining = remaining_for_tools(&ledger, &request.printer, &request.mappings);
    if remaining.is_empty() {
        return None;
    }
    low_filament_from_ledger(&needs, &remaining, 1.1)
}

pub fn notice_for(printer: &str, notice: &LowFilamentNotice) -> PrintNotice {
    PrintNotice::low_filament(printer, &notice.line)
}

/// Documented source for the PR / Settings note.
pub fn source_label(source: LowFilamentSource) -> &'static str {
    match source {
        LowFilamentSource::Slice => "slice",
        LowFilamentSource::Ledger => "ledger",
    }
}

#[tauri::command]
pub(crate) async fn print_lab_low_filament_prefs(
    state: State<'_, ShellState>,
) -> Result<LowFilamentPrefs, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    Ok(load_prefs(&dir))
}

#[tauri::command]
pub(crate) async fn print_lab_low_filament_set_prefs(
    state: State<'_, ShellState>,
    enabled: bool,
) -> Result<LowFilamentPrefs, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    save_prefs(
        &dir,
        LowFilamentPrefs {
            enabled,
            answered: true,
        },
    )
}

/// Whether the Yes/No opt-in should be shown (`now`) or never again.
#[tauri::command]
pub(crate) async fn print_lab_low_filament_ask(
    state: State<'_, ShellState>,
) -> Result<&'static str, String> {
    require_print_lab()?;
    let prefs = load_prefs(&state.config_dir);
    Ok(if prefs.answered { "never" } else { "now" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use nyx_core::creality::{JobFacts, ToolNeed};
    use nyx_core::print_ledger::SpoolEdit;

    use crate::print_lab::send::SlotRefDto;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "print-lab-low-filament-{tag}-{}-{}",
                std::process::id(),
                nyx_core::now_ms()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn heads_up_uses_ledger_when_a_mapped_spool_is_short() {
        let dir = TempDir::new("heads-up");
        save_prefs(
            &dir.0,
            LowFilamentPrefs {
                enabled: true,
                answered: true,
            },
        )
        .unwrap();
        print_ledger::save_spool(
            &dir.0,
            SpoolEdit {
                id: Some("red".into()),
                name: Some("Red PLA".into()),
                vendor: None,
                material: Some("PLA".into()),
                color: Some("#ff0000".into()),
                grams: Some(10.0),
                capacity: Some(1000.0),
                printer: Some("Workshop".into()),
                slot: Some(Some(SlotAt {
                    box_id: 1,
                    slot_id: 0,
                })),
            },
            1,
        )
        .unwrap();
        let job = JobFacts {
            tools: vec![ToolNeed {
                tool: 0,
                material: Some("PLA".into()),
                color: Some("#FF0000".into()),
                grams: Some(20.0),
                nozzle_temp: None,
            }],
            bytes: None,
            manual_pa: false,
        };
        let request = SendPrepareRequest {
            file: "part.gcode".into(),
            printer: "Workshop".into(),
            mappings: vec![SlotMappingInput {
                tool: 0,
                slot: Some(SlotRefDto {
                    box_id: 1,
                    slot_id: 0,
                }),
            }],
            use_spool_holder: false,
            skip_self_test: false,
            waste: Default::default(),
        };
        let notice = heads_up(&dir.0, &request, Some(&job)).expect("short spool");
        assert_eq!(notice.source, LowFilamentSource::Ledger);
        assert!(notice.line.contains("filament 1"));
        assert!(notice.line.contains("10 g"));
        assert_eq!(source_label(notice.source), "ledger");
    }

    #[test]
    fn heads_up_stays_quiet_when_opted_out() {
        let dir = TempDir::new("off");
        let request = SendPrepareRequest {
            file: "part.gcode".into(),
            printer: "Workshop".into(),
            mappings: vec![],
            use_spool_holder: false,
            skip_self_test: false,
            waste: Default::default(),
        };
        assert!(heads_up(&dir.0, &request, None).is_none());
    }
}
