//! Send & CFS `colorMatch` slot mapper for Print Lab: inspect painted-3MF /
//! `.gcode.3mf` / `.gcode` files, suggest A1–A4 slot mappings, upload G-code
//! without starting (`Upload Only`), or prepare a one-shot Tier-2 approval card
//! (`Upload & Print`) that sends `:9999` `colorMatch`, verifies Moonraker
//! `box.map`, and sends `multiColorPrint` once with zero auto-retry.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use nyx_core::creality::{
    preflight, snapshot, start, suggest_cfs_mapping, upload, Feed, Fleet, JobFacts, Link, Pace,
    PreflightAsk, Receipt, SlotRef, Snapshot, StartPermit, Target, ToolNeed, UserTap, Verdict,
    RECEIPT_TTL, UNMAPPED_MARK,
};
use nyx_core::print3d::{extract_plate_gcode, Painted, PaintedSummary, WasteReduction};
use nyx_core::print_ledger::KNOWN_GOOD_DIR;
use serde::{Deserialize, Serialize};
use tauri::State;

use super::file_cache::FileCache;
use super::{ledger, library, require_print_lab};
use crate::{off_main, ShellState};

const MAX_PENDING_CARDS: usize = 16;

struct PendingStart {
    printer: String,
    file: String,
    shown: Instant,
    receipt: Receipt,
}

static NEXT_CARD_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_STARTS: LazyLock<Mutex<HashMap<u64, PendingStart>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn prune_pending(map: &mut HashMap<u64, PendingStart>) {
    map.retain(|_, entry| !entry.receipt.expired() && entry.shown.elapsed() <= RECEIPT_TTL);
    while map.len() >= MAX_PENDING_CARDS {
        if let Some(oldest_id) = map.keys().min().copied() {
            map.remove(&oldest_id);
        } else {
            break;
        }
    }
}

fn target_for(config: &Path, name: &str) -> Result<(String, Target), String> {
    let fleet = Fleet::load(config)?;
    fleet
        .known(config)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("Unknown printer: {name}"))
}

fn address_of(target: &Target) -> String {
    match &target.link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { path } => path.display().to_string(),
    }
}

fn gcode_name_for(file: &str) -> String {
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".gcode") {
        file.to_string()
    } else if lower.ends_with(".gcode.3mf") {
        let stem = &file[..file.len() - ".gcode.3mf".len()];
        format!("{stem}.gcode")
    } else if lower.ends_with(".3mf") {
        let stem = &file[..file.len() - ".3mf".len()];
        format!("{stem}.gcode")
    } else {
        format!("{file}.gcode")
    }
}

pub(super) struct LoadedFile {
    pub(super) upload_name: String,
    pub(super) gcode_bytes: Option<Vec<u8>>,
    summary: Option<PaintedSummary>,
    has_paint_color: bool,
    has_slice_info: bool,
    pub(super) prediction_s: Option<f64>,
}

/// What the Send panel shows about a file. The G-code itself isn't kept, so an
/// upload always reads the file as it is then.
struct FileFacts {
    upload_name: String,
    summary: Option<PaintedSummary>,
    job: Option<JobFacts>,
    is_sliced: bool,
    has_paint_color: bool,
    has_slice_info: bool,
    prediction_s: Option<f64>,
}

static FACTS: FileCache<FileFacts> = FileCache::new(16);

fn file_facts(config: &Path, file: &str) -> Result<Arc<FileFacts>, String> {
    FACTS.get(&sendable_path(config, file)?, || {
        let loaded = load_library_file(config, file)?;
        Ok(FileFacts {
            job: build_job_facts(&loaded),
            is_sliced: loaded.gcode_bytes.is_some(),
            upload_name: loaded.upload_name,
            summary: loaded.summary,
            has_paint_color: loaded.has_paint_color,
            has_slice_info: loaded.has_slice_info,
            prediction_s: loaded.prediction_s,
        })
    })
}

/// The name of a copy of a print that went well, kept beside the models.
fn clone_name(file: &str) -> Option<&str> {
    file.strip_prefix(KNOWN_GOOD_DIR)?.strip_prefix('/')
}

fn sendable_path(config: &Path, file: &str) -> Result<PathBuf, String> {
    match clone_name(file) {
        Some(name) => ledger::clone_path(config, name),
        None => library::library_path(config, file),
    }
}

pub(super) fn load_library_file(config: &Path, file: &str) -> Result<LoadedFile, String> {
    let path = sendable_path(config, file)?;
    let raw = fs::read(&path).map_err(|e| format!("Couldn't read {file}: {e}"))?;
    let lower = file.to_ascii_lowercase();
    let upload_name = gcode_name_for(clone_name(file).unwrap_or(file));
    if lower.ends_with(".gcode") {
        let estimate = nyx_core::print3d::estimate_from_gcode(1, &raw);
        return Ok(LoadedFile {
            upload_name,
            gcode_bytes: Some(raw),
            summary: None,
            has_paint_color: false,
            has_slice_info: estimate.prediction_s.is_some() || !estimate.filaments.is_empty(),
            prediction_s: estimate.prediction_s,
        });
    }
    if lower.ends_with(".3mf") {
        let summary = Painted::read_summary(&raw)?;
        let gcode_bytes = extract_plate_gcode(&raw)?.map(|(_, bytes)| bytes);
        let has_paint_color = summary.has_paint_color;
        let has_slice_info = summary.has_slice_info;
        let prediction_s = summary.prediction_s;
        return Ok(LoadedFile {
            upload_name,
            gcode_bytes,
            summary: Some(summary),
            has_paint_color,
            has_slice_info,
            prediction_s,
        });
    }
    Err("Choose a .3mf, .gcode.3mf, or .gcode file.".into())
}

/// Fill missing material / color / grams on tools already in the job. Does not
/// invent new tools — `JobFacts::from_gcode` already picks the used T numbers,
/// and inventing unused comment slots breaks CFS auto-mapping.
fn enrich_tool_needs(into: &mut [ToolNeed], extra: &[ToolNeed]) {
    for tool in into.iter_mut() {
        let Some(s) = extra.iter().find(|e| e.tool == tool.tool) else {
            continue;
        };
        if tool.material.is_none() {
            tool.material = s.material.clone();
        }
        if tool.color.is_none() {
            tool.color = s.color.clone();
        }
        if tool.grams.is_none() {
            tool.grams = s.grams;
        }
    }
}

fn build_job_facts(loaded: &LoadedFile) -> Option<JobFacts> {
    let from_gcode = loaded
        .gcode_bytes
        .as_deref()
        .and_then(|bytes| JobFacts::from_gcode(Cursor::new(bytes)).ok().flatten());
    let from_summary = loaded
        .summary
        .as_ref()
        .map(PaintedSummary::to_tool_needs)
        .filter(|tools| !tools.is_empty());
    // Creality Print 8.0 idx lines fill grams/type/color on tools the body uses.
    let from_estimate = loaded.gcode_bytes.as_deref().map(|bytes| {
        nyx_core::print3d::estimate_from_gcode(1, bytes)
            .filaments
            .into_iter()
            .collect::<Vec<_>>()
    });

    match (from_gcode, from_summary) {
        (Some(mut facts), Some(extra)) => {
            enrich_tool_needs(&mut facts.tools, &extra);
            if let Some(est) = from_estimate.as_ref() {
                enrich_tool_needs(&mut facts.tools, est);
            }
            Some(facts)
        }
        (Some(mut facts), None) => {
            if let Some(est) = from_estimate.as_ref() {
                enrich_tool_needs(&mut facts.tools, est);
            }
            Some(facts)
        }
        (None, Some(mut tools)) => {
            if let Some(est) = from_estimate.as_ref() {
                enrich_tool_needs(&mut tools, est);
            }
            Some(JobFacts {
                tools,
                bytes: loaded.gcode_bytes.as_ref().map(|b| b.len() as u64),
                manual_pa: false,
                printer_model: None,
            })
        }
        // Footer-only / estimate-only files (no T changes, no paint summary):
        // use the comment slot list so CFS multicolor still gets every tool.
        (None, None) => from_estimate
            .filter(|t| !t.is_empty())
            .map(|tools| JobFacts {
                tools,
                bytes: loaded.gcode_bytes.as_ref().map(|b| b.len() as u64),
                manual_pa: false,
                printer_model: None,
            }),
    }
}

fn tool_id_label(tool: u8) -> String {
    format!("T{}{}", tool / 4 + 1, char::from(b'A' + tool % 4))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotRefDto {
    pub box_id: i64,
    pub slot_id: i64,
}

impl From<SlotRef> for SlotRefDto {
    fn from(s: SlotRef) -> Self {
        Self {
            box_id: s.box_id,
            slot_id: s.slot_id,
        }
    }
}

impl From<SlotRefDto> for SlotRef {
    fn from(s: SlotRefDto) -> Self {
        Self {
            box_id: s.box_id,
            slot_id: s.slot_id,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendFilamentView {
    pub index: u16,
    pub tool: u8,
    pub tool_id: String,
    pub color: Option<String>,
    pub material: Option<String>,
    pub grams: Option<f32>,
    pub meters: Option<f32>,
    pub painted_triangles: u32,
    pub from_paint: bool,
    pub from_slice_info: bool,
    pub suggested_slot: Option<SlotRefDto>,
    pub suggested_label: Option<String>,
    pub material_match: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendSlotView {
    pub box_id: i64,
    pub slot_id: i64,
    pub label: String,
    pub t_code: String,
    pub state: String,
    /// `?` when the printer can't read the spool, `/` when the slot is empty.
    pub mark: String,
    pub material: String,
    pub name: String,
    pub color: Option<String>,
    pub percent: Option<f32>,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendInspectView {
    pub file: String,
    pub upload_name: String,
    pub is_sliced: bool,
    pub has_paint_color: bool,
    pub has_slice_info: bool,
    pub prediction_s: Option<f64>,
    pub printer: Option<String>,
    pub has_cfs: bool,
    pub printer_error: Option<String>,
    /// What the printer is doing, when that keeps a new print from starting.
    pub printer_busy: Option<String>,
    pub filaments: Vec<SendFilamentView>,
    pub slots: Vec<SendSlotView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadResultView {
    pub printer: String,
    pub file: String,
    pub uploaded_name: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotMappingInput {
    pub tool: u8,
    pub slot: Option<SlotRefDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendPrepareRequest {
    pub file: String,
    pub printer: String,
    #[serde(default)]
    pub mappings: Vec<SlotMappingInput>,
    #[serde(default)]
    pub use_spool_holder: bool,
    #[serde(default)]
    pub skip_self_test: bool,
    #[serde(default)]
    pub waste: WasteReduction,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightCheckView {
    pub what: String,
    pub verdict: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotMappingSummary {
    pub tool: u8,
    pub tool_id: String,
    pub slot_label: String,
    pub t_code: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendApprovalCard {
    pub card_id: Option<u64>,
    pub printer: String,
    pub address: String,
    pub file: String,
    pub can_start: bool,
    pub checks: Vec<PreflightCheckView>,
    pub mappings: Vec<SlotMappingSummary>,
    pub waste_notes: Vec<String>,
    /// Opt-in low-filament heads-up line, when a mapped spool looks short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_filament: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendStartResult {
    pub printer: String,
    pub file: String,
    pub confirmed: bool,
}

fn inspect(config: &Path, file: &str, printer: Option<&str>) -> Result<SendInspectView, String> {
    let facts = file_facts(config, file)?;
    let job = facts.job.as_ref();

    let mut slots = Vec::new();
    let mut has_cfs = false;
    let mut printer_error = None;
    let mut printer_busy = None;
    let mut suggestions = Vec::new();

    if let Some(name) = printer.filter(|s| !s.trim().is_empty()) {
        match target_for(config, name).and_then(|(_, target)| snapshot(&target)) {
            Ok(snap) => {
                let state = snap.telemetry.state;
                printer_busy = state.busy().then(|| state.label().to_string());
                if let Some(cfs) = snap.cfs.as_ref().filter(|_| snap.fingerprint.creality_ws) {
                    has_cfs = true;
                    for slot in cfs.cfs_slots() {
                        slots.push(SendSlotView {
                            box_id: slot.at.box_id,
                            slot_id: slot.at.slot_id,
                            label: slot.at.label(),
                            t_code: slot.at.t_code(),
                            state: format!("{:?}", slot.state).to_ascii_lowercase(),
                            mark: slot.mark().to_string(),
                            material: slot.material.clone(),
                            name: slot.name.clone(),
                            color: slot.color.clone(),
                            percent: slot.percent,
                            selected: slot.selected,
                        });
                    }
                    let needs: Vec<ToolNeed> = job.map(|j| j.tools.clone()).unwrap_or_default();
                    suggestions = suggest_cfs_mapping(cfs, &needs);
                }
            }
            Err(err) => {
                printer_error = Some(err);
            }
        }
    }

    let mut filaments = Vec::new();
    if let Some(summary) = facts.summary.as_ref() {
        for f in &summary.filaments {
            let suggestion = suggestions.iter().find(|s| s.tool == f.tool);
            let job_tool = job.and_then(|j| j.tools.iter().find(|t| t.tool == f.tool));
            filaments.push(SendFilamentView {
                index: f.index,
                tool: f.tool,
                tool_id: tool_id_label(f.tool),
                color: f
                    .color
                    .clone()
                    .or_else(|| job_tool.and_then(|t| t.color.clone())),
                material: f
                    .material
                    .clone()
                    .or_else(|| job_tool.and_then(|t| t.material.clone())),
                grams: f.used_g.or_else(|| job_tool.and_then(|t| t.grams)),
                meters: f.used_m,
                painted_triangles: f.painted_triangles,
                from_paint: f.from_paint,
                from_slice_info: f.from_slice_info,
                suggested_slot: suggestion.and_then(|s| s.slot.map(Into::into)),
                suggested_label: suggestion.and_then(|s| s.slot_label.clone()),
                material_match: suggestion.is_some_and(|s| s.material_match),
                warning: suggestion.and_then(|s| s.warning.clone()),
            });
        }
    } else if let Some(job) = job {
        for t in &job.tools {
            let suggestion = suggestions.iter().find(|s| s.tool == t.tool);
            filaments.push(SendFilamentView {
                index: u16::from(t.tool) + 1,
                tool: t.tool,
                tool_id: tool_id_label(t.tool),
                color: t.color.clone(),
                material: t.material.clone(),
                grams: t.grams,
                meters: None,
                painted_triangles: 0,
                from_paint: false,
                from_slice_info: false,
                suggested_slot: suggestion.and_then(|s| s.slot.map(Into::into)),
                suggested_label: suggestion.and_then(|s| s.slot_label.clone()),
                material_match: suggestion.is_some_and(|s| s.material_match),
                warning: suggestion.and_then(|s| s.warning.clone()),
            });
        }
    }

    Ok(SendInspectView {
        file: file.to_string(),
        upload_name: facts.upload_name.clone(),
        is_sliced: facts.is_sliced,
        has_paint_color: facts.has_paint_color,
        has_slice_info: facts.has_slice_info,
        prediction_s: facts.prediction_s,
        printer: printer.map(str::to_string),
        has_cfs,
        printer_error,
        printer_busy,
        filaments,
        slots,
    })
}

fn upload_only(config: &Path, file: &str, printer: &str) -> Result<UploadResultView, String> {
    let loaded = load_library_file(config, file)?;
    let gcode = loaded
        .gcode_bytes
        .ok_or("Slice this 3MF before uploading it to the printer.")?;
    let (name, target) = target_for(config, printer)?;
    upload(&target, &loaded.upload_name, &gcode).map_err(|e| e.to_string())?;
    Ok(UploadResultView {
        printer: name,
        file: file.to_string(),
        uploaded_name: loaded.upload_name,
        bytes: gcode.len(),
    })
}

fn waste_notes(waste: WasteReduction) -> Vec<String> {
    let mut notes = Vec::new();
    if waste.flush_into_infill {
        notes.push("Flush into infill (applied on slice)".into());
    }
    if waste.flush_into_support {
        notes.push("Flush into supports (applied on slice)".into());
    }
    if waste.reduce_purge_volume {
        notes.push("Reduced prime-tower purge volume (25 mm³, applied on slice)".into());
    }
    notes
}

/// Refuse a print the printer can't start now, before the file goes out.
fn check_ready(printer: &str, seen: &Snapshot) -> Result<(), String> {
    let now = &seen.telemetry;
    if now.state.ready() {
        return Ok(());
    }
    let mut why = format!(
        "{printer} is {}, so nothing was uploaded.",
        now.state.label()
    );
    if let Some(message) = &now.message {
        why = format!("{why} {message}");
    }
    Err(why)
}

/// Refuse a print whose filaments have no slot, or a slot the printer can't
/// read, before the file goes out.
fn check_mappings(seen: &Snapshot, mappings: &[SlotMappingInput]) -> Result<(), String> {
    let Some(cfs) = seen.cfs.as_ref().filter(|_| seen.fingerprint.creality_ws) else {
        return Ok(());
    };
    // With an empty CFS the print comes from the spool holder.
    if cfs.feed_slots().next().is_none() {
        return Ok(());
    }
    for mapping in mappings {
        let filament = u16::from(mapping.tool) + 1;
        let Some(at) = mapping.slot.clone().map(SlotRef::from) else {
            return Err(format!(
                "Filament {filament} has no CFS slot ({UNMAPPED_MARK}). Choose one, then print."
            ));
        };
        let label = at.label();
        match cfs.slot(at).map_or("/", |slot| slot.mark()) {
            "?" => {
                return Err(format!(
                    "Slot {label} shows ?, so the printer can't read its spool. What it lists may be left over from the spool before. Set the filament on the printer or in Printers, then print."
                ))
            }
            "/" => return Err(format!("Slot {label} is empty (/). Load it or choose another.")),
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn prepare_print_with_pace(
    config: &Path,
    request: SendPrepareRequest,
) -> Result<SendApprovalCard, String> {
    let loaded = load_library_file(config, &request.file)?;
    let gcode = loaded
        .gcode_bytes
        .clone()
        .ok_or("Slice this 3MF before sending it to the printer.")?;
    let job = build_job_facts(&loaded);
    let (printer_name, target) = target_for(config, &request.printer)?;
    let address = address_of(&target);

    let seen = snapshot(&target)?;
    check_ready(&printer_name, &seen)?;
    if !request.use_spool_holder {
        check_mappings(&seen, &request.mappings)?;
    }

    upload(&target, &loaded.upload_name, &gcode).map_err(|e| e.to_string())?;

    let mut summary_mappings = Vec::new();
    let feed = if request.use_spool_holder {
        Feed::SpoolHolder
    } else {
        let mut pairs = Vec::new();
        for m in &request.mappings {
            if let Some(slot_dto) = &m.slot {
                let slot_ref: SlotRef = slot_dto.clone().into();
                pairs.push((m.tool, slot_ref));
                summary_mappings.push(SlotMappingSummary {
                    tool: m.tool,
                    tool_id: tool_id_label(m.tool),
                    slot_label: slot_ref.label(),
                    t_code: slot_ref.t_code(),
                });
            }
        }
        if pairs.is_empty() {
            Feed::Auto
        } else {
            Feed::Slots(pairs)
        }
    };

    let low_filament =
        super::low_filament::heads_up(config, &request, job.as_ref()).map(|n| n.line);

    let checked = preflight(
        &target,
        PreflightAsk {
            file: loaded.upload_name.clone(),
            job,
            feed,
            skip_self_test: request.skip_self_test,
        },
    )?;

    let checks: Vec<PreflightCheckView> = checked
        .checks
        .into_iter()
        .map(|c| PreflightCheckView {
            what: c.what.to_string(),
            verdict: match c.verdict {
                Verdict::Pass => "pass",
                Verdict::Confirm => "confirm",
                Verdict::Fail => "fail",
            }
            .to_string(),
            detail: c.detail,
        })
        .collect();

    let (card_id, can_start) = match checked.receipt {
        Some(receipt) => {
            if summary_mappings.is_empty() {
                for (tool, slot) in receipt.tool_slots() {
                    summary_mappings.push(SlotMappingSummary {
                        tool: *tool,
                        tool_id: tool_id_label(*tool),
                        slot_label: slot.at.label(),
                        t_code: slot.at.t_code(),
                    });
                }
            }
            let id = NEXT_CARD_ID.fetch_add(1, Ordering::Relaxed);
            let mut map = lock(&PENDING_STARTS);
            prune_pending(&mut map);
            map.insert(
                id,
                PendingStart {
                    printer: printer_name.clone(),
                    file: loaded.upload_name.clone(),
                    shown: Instant::now(),
                    receipt,
                },
            );
            (Some(id), true)
        }
        None => (None, false),
    };

    Ok(SendApprovalCard {
        card_id,
        printer: printer_name,
        address,
        file: loaded.upload_name,
        can_start,
        checks,
        mappings: summary_mappings,
        waste_notes: waste_notes(request.waste),
        low_filament,
    })
}

pub(super) fn approve_print_with_pace(card_id: u64, pace: Pace) -> Result<SendStartResult, String> {
    let pending = {
        let mut map = lock(&PENDING_STARTS);
        map.remove(&card_id)
    }
    .ok_or("This approval card was already used or expired. Run preflight again.")?;
    let permit = StartPermit::new(pending.receipt, UserTap::on_card(pending.shown))
        .map_err(|e| e.to_string())?;
    let sent = start(permit, pace, &|| false).map_err(|e| e.to_string())?;
    Ok(SendStartResult {
        printer: pending.printer,
        file: pending.file,
        confirmed: sent.confirmed,
    })
}

pub(super) fn discard_card(card_id: u64) {
    let mut map = lock(&PENDING_STARTS);
    map.remove(&card_id);
}

#[tauri::command]
pub(crate) async fn print_lab_send_inspect(
    state: State<'_, ShellState>,
    file: String,
    printer: Option<String>,
) -> Result<SendInspectView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || inspect(&dir, &file, printer.as_deref())).await?
}

#[tauri::command]
pub(crate) async fn print_lab_send_upload(
    state: State<'_, ShellState>,
    file: String,
    printer: String,
) -> Result<UploadResultView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || upload_only(&dir, &file, &printer)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_send_prepare_print(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    request: SendPrepareRequest,
) -> Result<SendApprovalCard, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let card = off_main(move || prepare_print_with_pace(&dir, request)).await??;
    if let Some(line) = card.low_filament.as_deref() {
        let notice = super::notice::PrintNotice::low_filament(&card.printer, line);
        #[cfg(desktop)]
        crate::os_extras::print_notice(&app, &notice);
        #[cfg(mobile)]
        {
            use tauri::Emitter as _;
            let _ = app.emit(super::notice::PRINT_NOTICE_EVENT, &notice);
        }
    }
    Ok(card)
}

#[tauri::command]
pub(crate) async fn print_lab_send_approve_print(card_id: u64) -> Result<SendStartResult, String> {
    require_print_lab()?;
    off_main(move || approve_print_with_pace(card_id, Pace::default())).await?
}

#[tauri::command]
pub(crate) async fn print_lab_send_discard_card(card_id: u64) -> Result<(), String> {
    require_print_lab()?;
    discard_card(card_id);
    Ok(())
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod tests;
