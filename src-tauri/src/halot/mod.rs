//! Halot resin workspace. Preparing a card writes nothing to the printer;
//! one approval consumes the card and runs its action once. A tier 1 card
//! (upload or pause) is approved by the click that asked for it.

use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use nyx_core::creality::{
    discover, snapshot, Bucket, Check, ControlError, Fleet, HalotAction, HalotConfirmation,
    HalotDraft, HalotFile, JobState, Link, Ports, Target, HALOT_OVERWRITE_WARNING, MAX_DISCOVERED,
    SCAN_WINDOW,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::{capabilities, ShellState};

pub const PROGRESS_EVENT: &str = "print-lab://halot-progress";
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_BROWSER_FILE: usize = 32 * 1024 * 1024;
const MAX_PENDING: usize = 16;
const MAX_SELECTED: usize = 4;

type PrinterKey = (PathBuf, SocketAddr);

#[derive(Clone)]
struct DiscoveredPrinter {
    config_dir: PathBuf,
    name: String,
    target: Target,
}

struct Selected {
    config_dir: PathBuf,
    file: Arc<HalotFile>,
    order: u64,
}

struct Pending {
    config_dir: PathBuf,
    printer: String,
    key: PrinterKey,
    draft: HalotDraft,
}

#[derive(Default)]
struct Memory {
    busy: bool,
    uploaded: Option<String>,
    progress: Option<Progress>,
    result: Option<ActionResult>,
    pause_sent: bool,
    stop_sent: bool,
}

#[derive(Default)]
struct Workspace {
    discovered: Vec<DiscoveredPrinter>,
    files: HashMap<String, Selected>,
    cards: HashMap<String, Pending>,
    memory: HashMap<PrinterKey, Memory>,
    credentials: HashMap<PrinterKey, String>,
}

static WORKSPACE: LazyLock<Mutex<Workspace>> = LazyLock::new(|| Mutex::new(Workspace::default()));
static NEXT: AtomicU64 = AtomicU64::new(1);

fn workspace() -> Result<MutexGuard<'static, Workspace>, String> {
    WORKSPACE
        .lock()
        .map_err(|_| "Couldn't read the Halot workspace.".to_string())
}

fn next_id(prefix: &str) -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{prefix}-{nonce:x}-{:x}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn address(target: &Target) -> Option<SocketAddr> {
    match &target.link {
        Link::Lan { ip, ports } => Some(SocketAddr::new(*ip, ports.halot)),
        Link::Usb { .. } => None,
    }
}

fn key(config_dir: &Path, target: &Target) -> Result<PrinterKey, String> {
    address(target)
        .map(|at| (config_dir.to_path_buf(), at))
        .ok_or_else(|| "Halot resin printers connect over the network.".to_string())
}

fn with_credential(config_dir: &Path, mut target: Target) -> Result<Target, String> {
    let at = key(config_dir, &target)?;
    if let Some(secret) = workspace()?.credentials.get(&at) {
        target.key = Some(secret.clone());
    }
    Ok(target)
}

fn resolve(config_dir: &Path, printer: &str) -> Result<(String, Target), String> {
    if let Some(name) = printer.strip_prefix("saved:") {
        let fleet = Fleet::load(config_dir)?;
        let (name, target) = fleet
            .known(config_dir)
            .into_iter()
            .find(|(n, _)| n == name)
            .ok_or_else(|| "That printer isn't in the saved fleet.".to_string())?;
        return Ok((name, with_credential(config_dir, target)?));
    }
    if let Some(ip) = printer.strip_prefix("found:") {
        let found = workspace()?
            .discovered
            .iter()
            .find(|d| {
                d.config_dir == config_dir
                    && address(&d.target).is_some_and(|at| at.ip().to_string() == ip)
            })
            .cloned()
            .ok_or_else(|| "That printer is no longer in the discovered list.".to_string())?;
        // A printer saved since discovery uses its saved address and key.
        let saved = Fleet::load(config_dir)?
            .known(config_dir)
            .into_iter()
            .find(|(_, t)| address(t).is_some() && address(t) == address(&found.target));
        let (name, target) = saved.unwrap_or((found.name, found.target));
        return Ok((name, with_credential(config_dir, target)?));
    }
    Err("Choose a Halot printer.".into())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterView {
    id: String,
    name: String,
    address: String,
    model: Option<String>,
    saved: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterList {
    printers: Vec<PrinterView>,
    unreachable: usize,
}

fn printers(config_dir: &Path, scan: bool) -> Result<PrinterList, String> {
    let mut candidates: Vec<(String, String, Target, bool)> = Fleet::load(config_dir)?
        .known(config_dir)
        .into_iter()
        .filter(|(_, t)| matches!(t.link, Link::Lan { .. }))
        .map(|(name, target)| (format!("saved:{name}"), name, target, true))
        .collect();

    if scan {
        let found = discover(SCAN_WINDOW)?;
        let mut added = Vec::new();
        for lead in found.into_iter().take(MAX_DISCOVERED) {
            let target = Target {
                link: Link::Lan {
                    ip: lead.ip,
                    ports: Ports::default(),
                },
                key: None,
            };
            if candidates
                .iter()
                .any(|(_, _, t, _)| address(t).map(|a| a.ip()) == Some(lead.ip))
            {
                continue;
            }
            added.push(DiscoveredPrinter {
                config_dir: config_dir.to_path_buf(),
                name: lead.name,
                target,
            });
        }
        let mut ws = workspace()?;
        for item in added {
            ws.discovered.retain(|d| {
                !(d.config_dir == item.config_dir && address(&d.target) == address(&item.target))
            });
            ws.discovered.push(item);
        }
    }

    let discovered = workspace()?
        .discovered
        .iter()
        .filter(|d| d.config_dir == config_dir)
        .cloned()
        .collect::<Vec<_>>();
    for d in discovered {
        if candidates
            .iter()
            .any(|(_, _, t, _)| address(t) == address(&d.target))
        {
            continue;
        }
        if let Some(at) = address(&d.target) {
            candidates.push((format!("found:{}", at.ip()), d.name, d.target, false));
        }
    }
    for candidate in &mut candidates {
        candidate.2 = with_credential(config_dir, candidate.2.clone())?;
    }

    let probed: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = candidates
            .iter()
            .map(|c| s.spawn(move || nyx_core::creality::probe(&c.2)))
            .collect();
        jobs.into_iter()
            .map(|job| job.join().ok().and_then(Result::ok))
            .collect()
    });
    let mut list = PrinterList {
        printers: Vec::new(),
        unreachable: 0,
    };
    for ((id, name, target, saved), found) in candidates.into_iter().zip(probed) {
        match found {
            Some(fp) if fp.bucket == Bucket::Halot => list.printers.push(PrinterView {
                id,
                name,
                address: address(&target)
                    .map(|a| a.ip().to_string())
                    .unwrap_or_default(),
                model: fp.model,
                saved,
            }),
            Some(_) => {}
            None if saved => list.unreachable += 1,
            None => {}
        }
    }
    Ok(list)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    address: String,
    file: String,
    sent: usize,
    total: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    ok: bool,
    message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusView {
    state: Option<JobState>,
    state_label: String,
    file: Option<String>,
    progress_pct: Option<f32>,
    layer: Option<u32>,
    layers: Option<u32>,
    eta_secs: Option<u64>,
    error: Option<String>,
    busy: bool,
    uploaded: Option<String>,
    upload: Option<Progress>,
    result: Option<ActionResult>,
    can_upload: bool,
    can_pause: bool,
    can_stop: bool,
}

fn observe(memory: &mut Memory, state: JobState) {
    if memory.busy {
        return;
    }
    if state != JobState::Printing {
        memory.pause_sent = false;
    }
    if state.ready() {
        memory.stop_sent = false;
    }
}

fn status(config_dir: &Path, printer: &str) -> Result<StatusView, String> {
    let (_, target) = resolve(config_dir, printer)?;
    let at = key(config_dir, &target)?;
    let read = snapshot(&target).and_then(|snap| {
        if snap.fingerprint.bucket == Bucket::Halot {
            Ok(snap)
        } else {
            Err("That printer is not a Halot resin printer.".to_string())
        }
    });
    let mut ws = workspace()?;
    let memory = ws.memory.entry(at).or_default();
    let (telemetry, error) = match read {
        Ok(snap) => {
            observe(memory, snap.telemetry.state);
            (Some(snap.telemetry), None)
        }
        Err(e) => (None, Some(e)),
    };
    let state = telemetry.as_ref().map(|t| t.state);
    let idle = !memory.busy;
    Ok(StatusView {
        state,
        state_label: state
            .map(|s| s.label().to_string())
            .unwrap_or_else(|| "offline".into()),
        file: telemetry.as_ref().and_then(|t| t.file.clone()),
        progress_pct: telemetry.as_ref().and_then(|t| t.progress_pct),
        layer: telemetry.as_ref().and_then(|t| t.layer),
        layers: telemetry.as_ref().and_then(|t| t.layers),
        eta_secs: telemetry.as_ref().and_then(|t| t.eta_secs),
        error,
        busy: memory.busy,
        uploaded: memory.uploaded.clone(),
        upload: memory.progress.clone(),
        result: memory.result.clone(),
        can_upload: idle && state.is_some_and(JobState::ready),
        can_pause: idle && state == Some(JobState::Printing) && !memory.pause_sent,
        can_stop: idle && state.is_some_and(|s| !s.ready()) && !memory.stop_sent,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) size: usize,
}

fn select(config_dir: &Path, name: String, bytes: Vec<u8>) -> Result<FileView, String> {
    let file = Arc::new(HalotFile::new(name, bytes)?);
    let id = next_id("resin");
    let mut ws = workspace()?;
    while ws.files.len() >= MAX_SELECTED {
        let oldest = ws
            .files
            .iter()
            .min_by_key(|(_, f)| f.order)
            .map(|(id, _)| id.clone());
        match oldest {
            Some(oldest) => {
                ws.files.remove(&oldest);
            }
            None => break,
        }
    }
    ws.files.insert(
        id.clone(),
        Selected {
            config_dir: config_dir.to_path_buf(),
            file: Arc::clone(&file),
            order: NEXT.fetch_add(1, Ordering::Relaxed),
        },
    );
    drop(ws);
    crate::print_lab::resin::record_selected(config_dir, &id, &file.name);
    Ok(FileView {
        id,
        name: file.name.clone(),
        size: file.bytes.len(),
    })
}

pub(crate) fn selected_file(config_dir: &Path, file_id: &str) -> Option<Arc<HalotFile>> {
    workspace()
        .ok()?
        .files
        .get(file_id)
        .filter(|entry| entry.config_dir == config_dir)
        .map(|entry| Arc::clone(&entry.file))
}

pub(crate) fn register_file(
    config_dir: &Path,
    name: String,
    bytes: Vec<u8>,
) -> Result<FileView, String> {
    select(config_dir, name, bytes)
}

#[cfg(any(desktop, test))]
fn read_file(config_dir: &Path, path: &Path) -> Result<FileView, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "That file name can't be read.".to_string())?
        .to_string();
    let lower = name.to_ascii_lowercase();
    if ![".cxdlp", ".cxdlpv4", ".ctb"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return Err("Choose a .cxdlp, .cxdlpv4 or .ctb file.".into());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("Couldn't open {name}: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Couldn't read {name}: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err("Choose a resin file of up to 1 GB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Couldn't read {name}: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("Choose a resin file of up to 1 GB.".into());
    }
    select(config_dir, name, bytes)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareRequest {
    printer: String,
    action: HalotAction,
    #[serde(default)]
    file_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalCard {
    id: String,
    tier: u8,
    printer: String,
    address: String,
    action: HalotAction,
    file: Option<String>,
    checks: Vec<Check>,
    warning: Option<&'static str>,
}

fn check_latch(memory: &Memory, action: HalotAction) -> Result<(), String> {
    if memory.busy {
        return Err("Another action is running on this printer.".into());
    }
    match action {
        HalotAction::Pause if memory.pause_sent => Err(
            "Pause was already sent. Check the printer; it won't be sent again until the printer's state changes."
                .into(),
        ),
        HalotAction::Stop if memory.stop_sent => Err(
            "Stop was already sent. Check the printer; it won't be sent again until the printer is ready."
                .into(),
        ),
        _ => Ok(()),
    }
}

fn prepare(config_dir: &Path, request: PrepareRequest) -> Result<ApprovalCard, String> {
    let (name, target) = resolve(config_dir, &request.printer)?;
    let at = key(config_dir, &target)?;
    let (file, uploaded) = {
        let mut ws = workspace()?;
        check_latch(ws.memory.entry(at.clone()).or_default(), request.action)?;
        let file = match &request.file_id {
            Some(id) => Some(Arc::clone(
                &ws.files
                    .get(id)
                    .filter(|f| f.config_dir == config_dir)
                    .ok_or_else(|| "Choose the resin file again.".to_string())?
                    .file,
            )),
            None => None,
        };
        let uploaded = ws.memory.get(&at).and_then(|m| m.uploaded.clone());
        (file, uploaded)
    };
    let draft = HalotDraft::prepare(target, request.action, file, uploaded.as_deref())?;
    let id = next_id("halot");
    let card = ApprovalCard {
        id: id.clone(),
        tier: if request.action.needs_confirmation() {
            2
        } else {
            1
        },
        printer: name,
        address: at.1.ip().to_string(),
        action: request.action,
        file: draft.file().map(str::to_string),
        checks: draft.checks().to_vec(),
        warning: request.action.uploads().then_some(HALOT_OVERWRITE_WARNING),
    };
    let mut ws = workspace()?;
    ws.cards.retain(|_, c| !c.draft.expired());
    if ws.cards.len() >= MAX_PENDING {
        return Err("Too many Halot actions are waiting for approval. Close one first.".into());
    }
    ws.cards.insert(
        id,
        Pending {
            config_dir: config_dir.to_path_buf(),
            printer: request.printer,
            key: at,
            draft,
        },
    );
    Ok(card)
}

struct Busy(PrinterKey);

impl Drop for Busy {
    fn drop(&mut self) {
        let mut ws = WORKSPACE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(memory) = ws.memory.get_mut(&self.0) {
            memory.busy = false;
        }
    }
}

fn approve(
    config_dir: &Path,
    id: &str,
    confirmation: HalotConfirmation,
    emit: &dyn Fn(&Progress),
) -> Result<ActionResult, String> {
    // One card, one attempt: take it out before anything else.
    let card = {
        let mut ws = workspace()?;
        match ws.cards.get(id) {
            Some(card) if card.config_dir == config_dir => ws.cards.remove(id),
            _ => None,
        }
    }
    .ok_or_else(|| "This approval card was already used or closed.".to_string())?;
    let (_, now) = resolve(config_dir, &card.printer)?;
    if &now != card.draft.target() {
        return Err(
            "The printer changed since the card was shown. Check the printer again.".into(),
        );
    }
    let action = card.draft.action();
    let file = card.draft.file().unwrap_or("").to_string();
    {
        let mut ws = workspace()?;
        let memory = ws.memory.entry(card.key.clone()).or_default();
        check_latch(memory, action)?;
        if action == HalotAction::Start && memory.uploaded.as_deref() != Some(file.as_str()) {
            return Err("The uploaded file changed. Upload the resin file again.".into());
        }
        memory.busy = true;
        memory.result = None;
        if action.uploads() {
            memory.progress = None;
        }
    }
    let busy = Busy(card.key.clone());
    let ip = card.key.1.ip().to_string();
    let mut progress = |sent: usize, total: usize| {
        let update = Progress {
            address: ip.clone(),
            file: file.clone(),
            sent,
            total,
        };
        if let Ok(mut ws) = workspace() {
            ws.memory.entry(card.key.clone()).or_default().progress = Some(update.clone());
        }
        emit(&update);
    };
    let outcome = card.draft.run(confirmation, &mut progress);
    let nothing_changed = matches!(
        outcome.error,
        Some(ControlError::NotSent(_) | ControlError::Refused(_))
    );
    let result = match &outcome.error {
        None => ActionResult {
            ok: true,
            message: match action {
                HalotAction::Upload => format!("Uploaded {file}. The print has not started."),
                HalotAction::UploadAndStart => format!("Uploaded {file} and started the print."),
                HalotAction::Start => format!("Started {file}."),
                HalotAction::Pause => "Pause was sent to the printer.".into(),
                HalotAction::Stop => "Stop was sent to the printer.".into(),
            },
        },
        Some(error) => ActionResult {
            ok: false,
            message: if outcome.uploaded {
                format!("Uploaded {file}, but starting the print failed. {error}")
            } else {
                error.to_string()
            },
        },
    };
    {
        let mut ws = workspace()?;
        let memory = ws.memory.entry(card.key.clone()).or_default();
        match action {
            HalotAction::Upload | HalotAction::UploadAndStart => {
                if outcome.uploaded {
                    memory.uploaded = Some(file.clone());
                } else if !nothing_changed || memory.progress.is_some() {
                    memory.uploaded = None;
                }
                if action == HalotAction::UploadAndStart
                    && outcome.uploaded
                    && (outcome.error.is_none() || !nothing_changed)
                {
                    memory.uploaded = None;
                    memory.pause_sent = false;
                    memory.stop_sent = false;
                }
            }
            HalotAction::Start => {
                if outcome.error.is_none() || !nothing_changed {
                    memory.uploaded = None;
                    memory.pause_sent = false;
                    memory.stop_sent = false;
                }
            }
            HalotAction::Pause => {
                if outcome.error.is_none() || !nothing_changed {
                    memory.pause_sent = true;
                }
            }
            HalotAction::Stop => {
                if outcome.error.is_none() || !nothing_changed {
                    memory.stop_sent = true;
                }
            }
        }
        memory.result = Some(result.clone());
        memory.busy = false;
    }
    drop(busy);
    Ok(result)
}

fn set_credential(config_dir: &Path, printer: &str, secret: String) -> Result<(), String> {
    let (_, mut target) = resolve(config_dir, printer)?;
    let at = key(config_dir, &target)?;
    if workspace()?.memory.get(&at).is_some_and(|m| m.busy) {
        return Err("Another action is running on this printer.".into());
    }
    let secret = secret.trim().to_string();
    if secret.is_empty() || secret.len() > 256 || secret.chars().any(char::is_control) {
        return Err("Enter the password or access token shown on the printer.".into());
    }
    target.key = Some(secret.clone());
    let snap = snapshot(&target)?;
    if snap.fingerprint.bucket != Bucket::Halot {
        return Err("That printer is not a Halot resin printer.".into());
    }
    workspace()?.credentials.insert(at, secret);
    Ok(())
}

fn require() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn halot_printers(
    state: State<'_, ShellState>,
    scan: bool,
) -> Result<PrinterList, String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || printers(&dir, scan)).await
}

#[tauri::command]
pub(crate) async fn halot_status(
    state: State<'_, ShellState>,
    printer: String,
) -> Result<StatusView, String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || status(&dir, &printer)).await
}

#[tauri::command]
pub(crate) async fn halot_pick(app: AppHandle) -> Result<Option<FileView>, String> {
    require()?;
    #[cfg(desktop)]
    {
        use tauri::Manager;
        use tauri_plugin_dialog::DialogExt;
        let dir = app.state::<ShellState>().config_dir.clone();
        blocking(move || {
            let Some(path) = app
                .dialog()
                .file()
                .set_title("Choose a sliced resin file")
                .add_filter(
                    "Resin files",
                    &["cxdlp", "cxdlpv4", "ctb", "CXDLP", "CXDLPV4", "CTB"],
                )
                .blocking_pick_file()
                .and_then(|p| p.into_path().ok())
            else {
                return Ok(None);
            };
            read_file(&dir, &path).map(Some)
        })
        .await
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err(crate::attach::NO_PICKER.into())
    }
}

#[tauri::command]
pub(crate) async fn halot_select_data(
    state: State<'_, ShellState>,
    name: String,
    bytes_base64: String,
) -> Result<FileView, String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || {
        if bytes_base64.len() > MAX_BROWSER_FILE.div_ceil(3) * 4 {
            return Err("That resin file is over 32 MiB.".into());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(bytes_base64)
            .map_err(|_| "Couldn't read the resin file.".to_string())?;
        if bytes.len() > MAX_BROWSER_FILE {
            return Err("That resin file is over 32 MiB.".into());
        }
        select(&dir, name, bytes)
    })
    .await
}

#[tauri::command]
pub(crate) async fn halot_prepare(
    state: State<'_, ShellState>,
    request: PrepareRequest,
) -> Result<ApprovalCard, String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || prepare(&dir, request)).await
}

#[tauri::command]
pub(crate) async fn halot_approve(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: String,
    confirmation: HalotConfirmation,
) -> Result<ActionResult, String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || {
        approve(&dir, &id, confirmation, &|progress| {
            let _ = app.emit(PROGRESS_EVENT, progress);
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn halot_discard(state: State<'_, ShellState>, id: String) -> Result<(), String> {
    require()?;
    let mut ws = workspace()?;
    if ws
        .cards
        .get(&id)
        .is_some_and(|card| card.config_dir == state.config_dir)
    {
        ws.cards.remove(&id);
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn halot_credential(
    state: State<'_, ShellState>,
    printer: String,
    secret: String,
) -> Result<(), String> {
    require()?;
    let dir = state.config_dir.clone();
    blocking(move || set_credential(&dir, &printer, secret)).await
}

#[cfg(test)]
mod tests;
