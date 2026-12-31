//! The Filament Ledger tab: spools, resin, a printer's past prints and copies
//! of the sliced files that printed well. The ledger itself is
//! [`nyx_core::print_ledger`], which the chat tools write too.

use std::collections::BTreeMap;
use std::io::BufReader;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use nyx_core::creality::{Fleet, JobEnd, Link, Target, Totals};
use nyx_core::print_ledger::{
    self as ledger, Job, Outcome, PastPrints, Resin, ResinEdit, SlicePresets, Spool, SpoolEdit,
    Tag, Untracked, KNOWN_GOOD_DIR,
};
use serde::Serialize;
use tauri::ipc::Response;
use tauri::State;

use super::library::file_below;
use super::{read_model_bytes, require_print_lab, MODELS_DIR, PREVIEW_MAX_BYTES};
use crate::{off_main, ShellState};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpoolView {
    #[serde(flatten)]
    spool: Spool,
    tag: Tag,
    /// How often its recent prints ended up each way.
    went: Vec<Went>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Went {
    outcome: Outcome,
    times: usize,
}

fn went(past: PastPrints) -> Vec<Went> {
    let seen = past.seen.into_iter();
    seen.map(|(outcome, times)| Went { outcome, times })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerView {
    spools: Vec<SpoolView>,
    resins: Vec<Resin>,
}

fn view(config: &Path) -> Result<LedgerView, String> {
    let saved = ledger::load(config)?;
    Ok(LedgerView {
        spools: saved
            .spools
            .iter()
            .map(|spool| SpoolView {
                tag: ledger::tag(spool),
                went: went(saved.past_of(spool)),
                spool: spool.clone(),
            })
            .collect(),
        resins: saved.resins,
    })
}

/// One printer's prints.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    jobs: Vec<Job>,
    totals: Option<Totals>,
    untracked: Vec<Untracked>,
    /// Why the printer wasn't read. The jobs are then the ones saved before.
    error: Option<String>,
}

fn saved_printer(config: &Path, name: &str) -> Result<(String, Target), String> {
    Fleet::load(config)?
        .known(config)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .ok_or_else(|| "That printer isn't in the saved fleet.".into())
}

fn history(config: &Path, printer: &str) -> Result<HistoryView, String> {
    let (name, target) = saved_printer(config, printer)?;
    let (synced, error) = match ledger::sync(config, &name, &target, nyx_core::now_ms()) {
        Ok((_, synced)) => (synced, None),
        Err(why) => (ledger::Synced::default(), Some(why)),
    };
    // A damaged ledger fails here too, so it is never shown as an empty one.
    let saved = ledger::load(config)?;
    Ok(HistoryView {
        jobs: ledger::jobs_of(&saved, &name),
        totals: synced.totals,
        untracked: synced.untracked,
        error,
    })
}

/// A copy of the sliced file a finished job ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClonedSlice {
    name: String,
    path: String,
    presets: SlicePresets,
}

fn known_good(config: &Path) -> PathBuf {
    config.join(MODELS_DIR).join(KNOWN_GOOD_DIR)
}

fn clone(config: &Path, printer: &str, job: &str) -> Result<ClonedSlice, String> {
    let (_, target) = saved_printer(config, printer)?;
    let path = ledger::clone_slice(&target, job, &known_good(config))?;
    let presets = std::fs::File::open(&path)
        .and_then(|f| ledger::slice_presets(BufReader::new(f)))
        .map_err(|e| format!("The cloned slice can't be read back: {e}"))?;
    Ok(ClonedSlice {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: path.display().to_string(),
        presets,
    })
}

/// Where a cloned slice is, from its plain file name.
pub(super) fn clone_path(config: &Path, name: &str) -> Result<PathBuf, String> {
    let file = Path::new(name);
    let plain = matches!(
        file.components().collect::<Vec<_>>()[..],
        [Component::Normal(_)]
    );
    if !plain || name.contains('/') || file.extension().is_none_or(|e| e != "gcode") {
        return Err("That isn't a cloned slice.".into());
    }
    file_below(
        known_good(config),
        name,
        "That cloned slice isn't in the Print Lab folder any more.",
    )
}

fn read_clone(config: &Path, name: &str) -> Result<Vec<u8>, String> {
    let path = clone_path(config, name)?;
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > PREVIEW_MAX_BYTES) {
        return Err("It is over 128 MiB, too large to preview. The file itself is saved.".into());
    }
    read_model_bytes(&path)
}

// --- When a print starts or ends ---

/// Saved printers seen printing, by name. Two can share one address.
static PRINTING: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// Whether a printer just started or stopped printing.
fn turned(name: &str, printing: bool) -> bool {
    let mut seen = PRINTING.lock().unwrap_or_else(|e| e.into_inner());
    seen.insert(name.to_string(), printing).unwrap_or(false) != printing
}

/// The saved printer that answers at an address, by the port it was read on.
fn printer_at(config: &Path, at: SocketAddr) -> Option<(String, Target)> {
    let known = Fleet::load(config).ok()?.known(config);
    known.into_iter().find(|(_, target)| {
        matches!(&target.link, Link::Lan { ip, ports }
            if *ip == at.ip() && [ports.moonraker, ports.octoprint].contains(&at.port()))
    })
}

/// [`saw`], for a reader that knows a printer by its address.
pub(crate) fn saw_at(config: &Path, at: SocketAddr, printing: bool) {
    if let Some((name, target)) = printer_at(config, at) {
        saw(config, &name, &target, printing);
    }
}

/// Seconds to wait before each try at counting. The printer writes its list a
/// moment after the last move, and a read can fail.
const TRIES: [u64; 3] = [5, 15, 60];

/// Note what a status read said. When a print just ended, count it in the
/// ledger while the printer still shows why. One just started is noted too, so
/// a printer with a wrong clock can't misplace it. A miss is caught up the next
/// time the ledger is opened, because the printer keeps its list.
pub(crate) fn saw(config: &Path, name: &str, target: &Target, printing: bool) {
    if !turned(name, printing) {
        return;
    }
    #[cfg(desktop)]
    {
        use nyx_core::learn::now::PrintPhase;
        let phases: Vec<PrintPhase> = PRINTING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|p| {
                if *p {
                    PrintPhase::Printing
                } else {
                    PrintPhase::None
                }
            })
            .collect();
        crate::situational::note_prints(&phases);
    }
    let (config, name, target) = (config.to_path_buf(), name.to_string(), target.clone());
    let _ = std::thread::Builder::new()
        .name("print-ledger".into())
        .spawn(move || {
            for wait in TRIES {
                std::thread::sleep(Duration::from_secs(wait));
                if counted(&config, &name, &target, printing) {
                    break;
                }
            }
        });
}

/// Whether the printer's list was read and agrees that the print ended.
fn counted(config: &Path, name: &str, target: &Target, printing: bool) -> bool {
    match ledger::sync(config, name, target, nyx_core::now_ms()) {
        Ok((now, _)) => {
            let newest = ledger::jobs_of(&now, name).first().map(|j| j.job.end);
            printing || newest != Some(JobEnd::Running)
        }
        Err(why) => {
            eprintln!("print ledger: a print wasn't counted yet: {why}");
            false
        }
    }
}

// --- Commands ---

#[tauri::command]
pub(crate) async fn print_lab_filament(state: State<'_, ShellState>) -> Result<LedgerView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || view(&dir)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_save_spool(
    state: State<'_, ShellState>,
    spool: SpoolEdit,
    measurements: Option<Vec<ledger::Calibration>>,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        ledger::save_spool_with_measurements(
            &dir,
            spool,
            measurements.unwrap_or_default(),
            nyx_core::now_ms(),
        )
        .map(drop)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn print_lab_remove_spool(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || ledger::remove_spool(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_save_resin(
    state: State<'_, ShellState>,
    resin: ResinEdit,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || ledger::save_resin(&dir, resin).map(drop)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_remove_resin(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || ledger::remove_resin(&dir, &id)).await?
}

/// Read a printer's past prints and count the new ones.
#[tauri::command]
pub(crate) async fn print_lab_print_history(
    state: State<'_, ShellState>,
    printer: String,
) -> Result<HistoryView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || history(&dir, &printer)).await?
}

/// Say which spool a print's filament came off, or that none counts. Returns
/// the printer's saved prints.
#[tauri::command]
pub(crate) async fn print_lab_count_print(
    state: State<'_, ShellState>,
    printer: String,
    job: String,
    tool: u8,
    spool: Option<String>,
) -> Result<Vec<Job>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let now = nyx_core::now_ms();
        ledger::assign(&dir, &printer, &job, tool, spool.as_deref(), now)?;
        Ok(ledger::jobs_of(&ledger::load(&dir)?, &printer))
    })
    .await?
}

fn rate(
    config: &Path,
    printer: &str,
    job: &str,
    outcome: Option<Outcome>,
) -> Result<Vec<Job>, String> {
    ledger::rate(config, printer, job, outcome, nyx_core::now_ms())?;
    Ok(ledger::jobs_of(&ledger::load(config)?, printer))
}

/// Tag the matching active job with a Vision Guard critical failure outcome.
pub(super) fn tag_vision_failure(
    config: &Path,
    printer: &str,
    file: Option<&str>,
    outcome: Outcome,
) -> Result<ledger::VisionIngest, String> {
    ledger::record_vision_outcome(config, printer, file, outcome, nyx_core::now_ms())
}

/// Save how a print turned out, or with `null` take that back. Returns the
/// printer's saved prints.
#[tauri::command]
pub(crate) async fn print_lab_rate_print(
    state: State<'_, ShellState>,
    printer: String,
    job: String,
    outcome: Option<Outcome>,
) -> Result<Vec<Job>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || rate(&dir, &printer, &job, outcome)).await?
}

/// Copy the exact sliced file a finished print ran from the printer.
#[tauri::command]
pub(crate) async fn print_lab_clone_slice(
    state: State<'_, ShellState>,
    printer: String,
    job: String,
) -> Result<ClonedSlice, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || clone(&dir, &printer, &job)).await?
}

/// A cloned slice, for the Slicer tab's preview.
#[tauri::command]
pub(crate) async fn print_lab_read_clone(
    state: State<'_, ShellState>,
    name: String,
) -> Result<Response, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || read_clone(&dir, &name))
        .await?
        .map(Response::new)
}

#[cfg(test)]
#[path = "ledger_tests.rs"]
mod tests;
