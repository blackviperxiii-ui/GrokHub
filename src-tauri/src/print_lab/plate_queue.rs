//! Tauri IPC commands for Print Lab's per-printer plate queue.
//!
//! The queue lives inside Nyx (`print-lab-plate-queue.json`) and never uses
//! Moonraker `[job_queue]` auto-transitions or `load_on_startup`. Starting a
//! queued plate always delegates to [`super::send::prepare_print_with_pace`]
//! and [`super::send::approve_print_with_pace`] so K2 CFS `:9999` filament
//! mapping, Moonraker `box.map` verification, default calibration, and the
//! physical bed-clear approval check stay identical to Send.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use nyx_core::creality::Pace;
use nyx_core::print3d::plate_queue::{
    CooldownPrefs, ObservedJobState, PlateQueueStore, PlateSlotMapping, PrinterQueue, QueuePhase,
    QueuedPlate, RemovedPlate, TelemetrySample,
};
use nyx_core::print3d::WasteReduction;
use serde::{Deserialize, Serialize};
use tauri::State;

use super::notice::PrintNotice;
use super::require_print_lab;
use super::send::{
    self, SendApprovalCard, SendPrepareRequest, SendStartResult, SlotMappingInput, SlotRefDto,
};
use crate::{off_main, ShellState};

static QUEUE_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

fn safe_thumbnail(src: Option<String>) -> Option<String> {
    let trimmed = src?.trim().to_string();
    let rest = trimmed.strip_prefix("data:image/")?;
    let (mime, b64) = rest.split_once(";base64,")?;
    if !matches!(mime, "png" | "jpeg" | "jpg" | "webp" | "gif") {
        return None;
    }
    if b64.is_empty()
        || !b64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return None;
    }
    Some(trimmed)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterQueueView {
    pub printer: String,
    pub phase: QueuePhase,
    pub status_line: String,
    pub next_item_id: Option<String>,
    pub offline: bool,
    pub bed_temp_c: Option<f32>,
    pub awaiting_cooldown: bool,
    pub bed_cooled: bool,
    pub cooled_at_temp_c: Option<f32>,
    pub approving_item_id: Option<String>,
    pub items: Vec<QueuedPlate>,
}

impl PrinterQueueView {
    fn from_queue(queue: &PrinterQueue, cooldown: &CooldownPrefs) -> Self {
        Self {
            printer: queue.printer.clone(),
            phase: queue.phase(cooldown),
            status_line: queue.status_line(cooldown),
            next_item_id: queue.next_actionable().map(|i| i.id.clone()),
            offline: queue.offline,
            bed_temp_c: queue.bed_temp_c,
            awaiting_cooldown: queue.awaiting_cooldown,
            bed_cooled: queue.bed_cooled,
            cooled_at_temp_c: queue.cooled_at_temp_c,
            approving_item_id: queue.approving_item_id.clone(),
            items: queue.items.clone(),
        }
    }

    fn empty(printer: &str, cooldown: &CooldownPrefs) -> Self {
        let queue = PrinterQueue::new(printer.trim());
        Self::from_queue(&queue, cooldown)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateQueueSnapshot {
    pub cooldown: CooldownPrefs,
    pub queues: Vec<PrinterQueueView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueAddRequest {
    pub printer: String,
    pub file: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub estimate_secs: Option<u64>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub mappings: Vec<PlateSlotMapping>,
    #[serde(default)]
    pub use_spool_holder: bool,
    #[serde(default)]
    pub skip_self_test: bool,
    #[serde(default)]
    pub waste: WasteReduction,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueTelemetryInput {
    pub reachable: bool,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub bed_temp_c: Option<f32>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueRemoveResult {
    pub queue: PrinterQueueView,
    pub removed: RemovedPlate,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueApproveResult {
    pub start: SendStartResult,
    pub queue: PrinterQueueView,
}

fn with_store<T>(
    config_dir: &Path,
    f: impl FnOnce(&mut PlateQueueStore) -> Result<(T, bool), String>,
) -> Result<T, String> {
    let _guard = QUEUE_LOCK
        .lock()
        .map_err(|_| "Couldn't update the plate queue.".to_string())?;
    let mut store = PlateQueueStore::load(config_dir)?;
    let (value, dirty) = f(&mut store)?;
    if dirty {
        store.save(config_dir)?;
    }
    Ok(value)
}

fn view_of(store: &PlateQueueStore, printer: &str) -> PrinterQueueView {
    store
        .get(printer)
        .map(|q| PrinterQueueView::from_queue(q, &store.cooldown))
        .unwrap_or_else(|| PrinterQueueView::empty(printer, &store.cooldown))
}

fn fresh_item_id() -> String {
    let seq = NEXT_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("pq-{}-{seq}", nyx_core::now_ms())
}

fn list_queues(config_dir: &Path) -> Result<PlateQueueSnapshot, String> {
    let _guard = QUEUE_LOCK
        .lock()
        .map_err(|_| "Couldn't read the plate queue.".to_string())?;
    let store = PlateQueueStore::load(config_dir)?;
    let queues = store
        .queues
        .iter()
        .map(|q| PrinterQueueView::from_queue(q, &store.cooldown))
        .collect();
    Ok(PlateQueueSnapshot {
        cooldown: store.cooldown,
        queues,
    })
}

fn add_plate(config_dir: &Path, request: QueueAddRequest) -> Result<PrinterQueueView, String> {
    let loaded = send::load_library_file(config_dir, &request.file)?;
    if loaded.gcode_bytes.is_none() {
        return Err("Slice this 3MF before adding it to the plate queue.".into());
    }
    let estimate_secs = request.estimate_secs.or_else(|| {
        loaded
            .prediction_s
            .filter(|secs| secs.is_finite() && *secs >= 0.0)
            .map(|secs| secs.round() as u64)
    });
    let (estimate_grams, filaments) = match loaded.gcode_bytes.as_deref() {
        Some(bytes) => {
            let plate = nyx_core::print3d::estimate_from_gcode(1, bytes);
            let filaments: Vec<_> = plate
                .filaments
                .iter()
                .map(|f| nyx_core::print3d::plate_queue::PlateFilamentNeed {
                    tool: f.tool,
                    material: f.material.clone(),
                    color: f.color.clone(),
                    grams: f.grams,
                })
                .collect();
            let grams = filaments
                .iter()
                .map(|f| f.grams)
                .sum::<Option<f32>>()
                .filter(|g| g.is_finite() && *g >= 0.0);
            (grams, filaments)
        }
        None => (None, Vec::new()),
    };
    let file = request.file.trim().to_string();
    let display_name = request
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            file.rsplit('/')
                .next()
                .unwrap_or(&file)
                .replace(".gcode.3mf", "")
                .replace(".gcode", "")
        });
    let plate = QueuedPlate {
        id: fresh_item_id(),
        file,
        name: display_name,
        printer: request.printer.trim().to_string(),
        estimate_secs,
        estimate_grams,
        filaments,
        thumbnail: safe_thumbnail(request.thumbnail),
        mappings: request.mappings,
        use_spool_holder: request.use_spool_holder,
        skip_self_test: request.skip_self_test,
        waste: request.waste,
        state: nyx_core::print3d::plate_queue::QueueItemState::Queued,
        failure_reason: None,
        added_at_ms: nyx_core::now_ms(),
    };
    with_store(config_dir, |store| {
        store.add_plate(&request.printer, plate)?;
        Ok((view_of(store, &request.printer), true))
    })
}

fn reorder_plate(
    config_dir: &Path,
    printer: &str,
    item_id: &str,
    to_index: usize,
) -> Result<PrinterQueueView, String> {
    with_store(config_dir, |store| {
        store.reorder_item(printer, item_id, to_index)?;
        Ok((view_of(store, printer), true))
    })
}

fn remove_plate(
    config_dir: &Path,
    printer: &str,
    item_id: &str,
) -> Result<QueueRemoveResult, String> {
    with_store(config_dir, |store| {
        let removed = store.remove_item(printer, item_id)?;
        Ok((
            QueueRemoveResult {
                queue: view_of(store, printer),
                removed,
            },
            true,
        ))
    })
}

fn restore_plate(config_dir: &Path, removed: RemovedPlate) -> Result<PrinterQueueView, String> {
    let printer = removed.printer.clone();
    with_store(config_dir, |store| {
        store.restore_item(removed)?;
        Ok((view_of(store, &printer), true))
    })
}

fn skip_plate(config_dir: &Path, printer: &str, item_id: &str) -> Result<PrinterQueueView, String> {
    with_store(config_dir, |store| {
        store.skip_item(printer, item_id)?;
        Ok((view_of(store, printer), true))
    })
}

fn observe_printer(
    config_dir: &Path,
    printer: &str,
    input: QueueTelemetryInput,
) -> Result<(PrinterQueueView, Option<PrintNotice>), String> {
    let sample = TelemetrySample {
        reachable: input.reachable,
        state: input
            .state
            .as_deref()
            .map(ObservedJobState::from_label)
            .unwrap_or(ObservedJobState::Unknown),
        bed_temp_c: input.bed_temp_c,
        file: input.file,
        message: input.message,
    };
    with_store(config_dir, |store| {
        let outcome = store.observe_telemetry(printer, &sample);
        let notice = outcome.cooldown_alert.map(|alert| {
            PrintNotice::bed_cooled(
                &alert.printer,
                &alert.item_id,
                &alert.item_name,
                alert.bed_temp_c,
            )
        });
        Ok(((view_of(store, printer), notice), outcome.changed))
    })
}

fn prepare_request_for_item(item: &QueuedPlate) -> SendPrepareRequest {
    let mappings = item
        .mappings
        .iter()
        .map(|m| SlotMappingInput {
            tool: m.tool,
            slot: m
                .box_id
                .zip(m.slot_id)
                .map(|(box_id, slot_id)| SlotRefDto { box_id, slot_id }),
        })
        .collect();
    SendPrepareRequest {
        file: item.file.clone(),
        printer: item.printer.clone(),
        mappings,
        use_spool_holder: item.use_spool_holder,
        skip_self_test: item.skip_self_test,
        waste: item.waste,
    }
}

fn prepare_start(
    config_dir: &Path,
    printer: &str,
    item_id: &str,
) -> Result<SendApprovalCard, String> {
    let item = {
        let _guard = QUEUE_LOCK
            .lock()
            .map_err(|_| "Couldn't read the plate queue.".to_string())?;
        let store = PlateQueueStore::load(config_dir)?;
        let queue = store
            .get(printer)
            .ok_or("No plate queue exists for this printer.")?;
        queue
            .items
            .iter()
            .find(|i| i.id == item_id)
            .cloned()
            .ok_or("That plate isn't in this queue.")?
    };
    if !item.state.is_pending() {
        return Err("Only a queued plate can be reviewed to start.".into());
    }
    let card = send::prepare_print_with_pace(config_dir, prepare_request_for_item(&item))?;
    with_store(config_dir, |store| {
        store.begin_approval(printer, item_id)?;
        Ok(((), true))
    })?;
    Ok(card)
}

fn approve_start_with_pace(
    config_dir: &Path,
    printer: &str,
    item_id: &str,
    card_id: u64,
    pace: Pace,
) -> Result<QueueApproveResult, String> {
    match send::approve_print_with_pace(card_id, pace) {
        Ok(start) => {
            let queue = with_store(config_dir, |store| {
                store.mark_started_after_approval(printer, item_id)?;
                Ok((view_of(store, printer), true))
            })?;
            Ok(QueueApproveResult { start, queue })
        }
        Err(err) => {
            let _ = with_store(config_dir, |store| {
                store.cancel_approval(printer, item_id);
                Ok(((), true))
            });
            Err(err)
        }
    }
}

fn cancel_approval(
    config_dir: &Path,
    printer: &str,
    item_id: &str,
    card_id: Option<u64>,
) -> Result<PrinterQueueView, String> {
    if let Some(id) = card_id {
        send::discard_card(id);
    }
    with_store(config_dir, |store| {
        store.cancel_approval(printer, item_id);
        Ok((view_of(store, printer), true))
    })
}

fn get_cooldown_prefs(config_dir: &Path) -> Result<CooldownPrefs, String> {
    let _guard = QUEUE_LOCK
        .lock()
        .map_err(|_| "Couldn't read the plate queue.".to_string())?;
    Ok(PlateQueueStore::load(config_dir)?.cooldown)
}

fn set_cooldown_prefs(config_dir: &Path, prefs: CooldownPrefs) -> Result<CooldownPrefs, String> {
    with_store(config_dir, |store| {
        store.set_cooldown(prefs)?;
        Ok((store.cooldown, true))
    })
}

#[tauri::command]
pub(crate) async fn print_lab_queue_list(
    state: State<'_, ShellState>,
) -> Result<PlateQueueSnapshot, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || list_queues(&dir)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_add(
    state: State<'_, ShellState>,
    request: QueueAddRequest,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || add_plate(&dir, request)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_reorder(
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
    to_index: usize,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || reorder_plate(&dir, &printer, &item_id, to_index)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_remove(
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
) -> Result<QueueRemoveResult, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || remove_plate(&dir, &printer, &item_id)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_restore(
    state: State<'_, ShellState>,
    removed: RemovedPlate,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || restore_plate(&dir, removed)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_skip(
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || skip_plate(&dir, &printer, &item_id)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_observe(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    printer: String,
    sample: QueueTelemetryInput,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let (view, notice) = off_main(move || observe_printer(&dir, &printer, sample)).await??;
    if let Some(notice) = notice {
        #[cfg(desktop)]
        crate::os_extras::print_notice(&app, &notice);
        #[cfg(mobile)]
        {
            use tauri::Emitter as _;
            let _ = app.emit(super::notice::PRINT_NOTICE_EVENT, &notice);
        }
    }
    Ok(view)
}

#[tauri::command]
pub(crate) async fn print_lab_queue_prepare_start(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
) -> Result<SendApprovalCard, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let card = off_main(move || prepare_start(&dir, &printer, &item_id)).await??;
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
pub(crate) async fn print_lab_queue_approve_start(
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
    card_id: u64,
) -> Result<QueueApproveResult, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || approve_start_with_pace(&dir, &printer, &item_id, card_id, Pace::default()))
        .await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_cancel_approval(
    state: State<'_, ShellState>,
    printer: String,
    item_id: String,
    card_id: Option<u64>,
) -> Result<PrinterQueueView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || cancel_approval(&dir, &printer, &item_id, card_id)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_get_cooldown_prefs(
    state: State<'_, ShellState>,
) -> Result<CooldownPrefs, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || get_cooldown_prefs(&dir)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_queue_set_cooldown_prefs(
    state: State<'_, ShellState>,
    prefs: CooldownPrefs,
) -> Result<CooldownPrefs, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || set_cooldown_prefs(&dir, prefs)).await?
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Cursor, Write as _};
    use std::net::{IpAddr, Ipv4Addr, TcpListener};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};
    use nyx_core::print3d::plate_queue::QueueItemState;
    use serde_json::{json, Map, Value};
    use tungstenite::Message;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "print-lab-queue-{tag}-{}-{}",
                std::process::id(),
                nyx_core::now_ms()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("print-lab")).unwrap();
            Self(dir)
        }

        fn write_file(&self, name: &str, bytes: &[u8]) {
            fs::write(self.0.join("print-lab").join(name), bytes).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SAMPLE_GCODE: &[u8] = b"\
; filament_type = PLA;PETG\n\
; filament_colour = #FF0000;#00FF00\n\
; filament used [g] = 10.0, 15.0\n\
T0\nG1 X10 Y10\nT1\nG1 X20 Y20\n";

    fn painted_3mf() -> Vec<u8> {
        let model = br#"<model><object id="1"><mesh><triangles>
            <triangle v1="0" v2="1" v3="2" paint_color="4"/>
            <triangle v1="0" v2="2" v3="3" paint_color="8"/>
        </triangles></mesh></object></model>"#;
        let settings =
            br##"{"filament_colour":["#FF0000","#00FF00"],"filament_type":["PLA","PETG"]}"##;
        let slice_info = br##"<config><plate>
            <metadata key="index" value="1"/>
            <metadata key="prediction" value="1800"/>
            <filament id="1" type="PLA" color="#FF0000" used_g="10.0" used_m="3.3"/>
            <filament id="2" type="PETG" color="#00FF00" used_g="15.0" used_m="5.0"/>
        </plate></config>"##;
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            ("3D/Objects/object_1.model", model.as_slice()),
            ("Metadata/project_settings.config", settings.as_slice()),
            ("Metadata/slice_info.config", slice_info.as_slice()),
            ("Metadata/plate_1.gcode", SAMPLE_GCODE),
        ] {
            out.start_file(name, opts).unwrap();
            out.write_all(data).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    struct FakeK2 {
        ports: Ports,
        heard: Arc<Mutex<Vec<String>>>,
        mr_paths: Arc<Mutex<Vec<String>>>,
    }

    impl FakeK2 {
        fn start(box_map: Value) -> Self {
            let heard = Arc::new(Mutex::new(Vec::new()));
            let mr_paths = Arc::new(Mutex::new(Vec::new()));

            let boxs = json!({"materialBoxs": [
                {"id": 1, "type": 0, "state": 1, "materials": [
                    {"id": 0, "vendor": "Generic", "type": "PLA", "name": "PLA", "color": "#0ff0000", "state": 2, "percent": 90, "selected": 0, "minTemp": 190, "maxTemp": 240},
                    {"id": 1, "vendor": "Generic", "type": "PETG", "name": "PETG", "color": "#000ff00", "state": 2, "percent": 90, "selected": 0, "minTemp": 220, "maxTemp": 260},
                    {"id": 2, "type": "", "state": 0},
                    {"id": 3, "vendor": "Generic", "type": "PLA", "name": "PLA", "color": "#00000ff", "state": 2, "percent": 90, "selected": 0, "minTemp": 190, "maxTemp": 240},
                ]}
            ]});

            let Value::Object(mut base) = json!({
                "state": 0, "nozzleTemp": "26.0", "targetNozzleTemp": 0,
                "bedTemp0": "25.0", "targetBedTemp0": 0, "maxNozzleTemp": 320,
                "maxBedTemp": 120, "printFileName": "", "printProgress": 0,
                "printLeftTime": 0, "deviceState": 0,
            }) else {
                unreachable!()
            };
            base.insert("boxsInfo".into(), boxs);
            let state = Arc::new(Mutex::new(base));

            let web_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let web_port = web_server.server_addr().to_ip().unwrap().port();
            std::thread::spawn(move || {
                for req in web_server.incoming_requests() {
                    let body = json!({"model": "F008", "mac": "AA:BB:CC:00:11:22", "version": "1"})
                        .to_string();
                    let resp = tiny_http::Response::from_string(body).with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    );
                    let _ = req.respond(resp);
                }
            });

            let ws_listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let ws_port = ws_listener.local_addr().unwrap().port();
            let ws_heard = Arc::clone(&heard);
            let ws_state = Arc::clone(&state);
            std::thread::spawn(move || {
                for incoming in ws_listener.incoming().flatten() {
                    let heard = Arc::clone(&ws_heard);
                    let state = Arc::clone(&ws_state);
                    std::thread::spawn(move || {
                        let Ok(mut ws) = tungstenite::accept(incoming) else {
                            return;
                        };
                        let _ = ws.send(Message::text(r#"{"ModeCode":"heart_beat"}"#));
                        while let Ok(got) = ws.read() {
                            let Message::Text(text) = got else { continue };
                            let Ok(ask) = serde_json::from_str::<Value>(text.as_str()) else {
                                continue;
                            };
                            let params = &ask["params"];
                            let mut now = state.lock().unwrap();
                            if ask["method"] == "set" {
                                heard.lock().unwrap().push(format!("set {params}"));
                                if params.get("multiColorPrint").is_some() {
                                    now.insert("state".into(), json!(1));
                                    now.insert(
                                        "printFileName".into(),
                                        json!("/mnt/UDISK/printer_data/gcodes/plate.gcode"),
                                    );
                                }
                            }
                            let mut frame = now.clone();
                            for only_asked in ["boxsInfo", "retGcodeFileInfo2"] {
                                frame.remove(only_asked);
                            }
                            if params.get("boxsInfo").is_some() {
                                let mut only = Map::new();
                                if let Some(v) = now.get("boxsInfo") {
                                    only.insert("boxsInfo".into(), v.clone());
                                }
                                frame = only;
                            }
                            drop(now);
                            let _ = ws.send(Message::text(Value::Object(frame).to_string()));
                        }
                    });
                }
            });

            let mr_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let mr_port = mr_server.server_addr().to_ip().unwrap().port();
            let seen_paths = Arc::clone(&mr_paths);
            let uploaded_size = Arc::new(Mutex::new(None::<usize>));
            std::thread::spawn(move || {
                for mut req in mr_server.incoming_requests() {
                    let url = req.url().to_string();
                    let method = req.method().as_str().to_string();
                    seen_paths.lock().unwrap().push(format!("{method} {url}"));
                    let body = if method == "POST" && url.starts_with("/server/files/upload") {
                        let mut raw = Vec::new();
                        let _ = req.as_reader().read_to_end(&mut raw);
                        let text = String::from_utf8_lossy(&raw);
                        let name = text
                            .split("filename=\"")
                            .nth(1)
                            .and_then(|s| s.split('"').next())
                            .unwrap_or("plate.gcode")
                            .to_string();
                        let size = text
                            .split("filename=\"")
                            .nth(1)
                            .and_then(|s| s.split("\r\n\r\n").nth(1))
                            .and_then(|s| s.split("\r\n--").next())
                            .map_or(0, str::len);
                        *uploaded_size.lock().unwrap() = Some(size);
                        json!({"result": {"item": {"path": name, "size": size}}})
                    } else if url == "/server/info" {
                        json!({"result": {"klippy_state": "ready"}})
                    } else if url == "/server/files/roots" {
                        json!({"result": [{"name": "gcodes", "path": "/mnt/UDISK/printer_data/gcodes"}]})
                    } else if url.starts_with("/server/files/metadata?filename=") {
                        let size = uploaded_size.lock().unwrap().unwrap_or(SAMPLE_GCODE.len());
                        json!({"result": {
                            "size": size,
                            "filament_type": "PLA;PETG",
                            "referenced_tools": [0, 1],
                            "filament_weights": [10.0, 15.0],
                            "filament_colors": ["#FF0000", "#00FF00"],
                            "first_layer_extr_temp": 220.0,
                        }})
                    } else if url == "/printer/objects/query?box" {
                        json!({"result": {"status": {"box": {"map": box_map}}}})
                    } else if url.starts_with("/printer/objects/query?") {
                        json!({"result": {"status": {
                            "webhooks": {"state": "ready"},
                            "print_stats": {"state": "standby", "filename": ""},
                            "display_status": {"progress": 0.0},
                            "extruder": {"temperature": 25.0, "target": 0.0},
                            "heater_bed": {"temperature": 25.0, "target": 0.0},
                        }}})
                    } else {
                        json!({})
                    };
                    let resp = tiny_http::Response::from_string(body.to_string()).with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    );
                    let _ = req.respond(resp);
                }
            });

            Self {
                ports: Ports {
                    web: web_port,
                    moonraker: mr_port,
                    stock: ws_port,
                    halot: 1,
                    octoprint: 1,
                },
                heard,
                mr_paths,
            }
        }

        fn save_in_fleet(&self, dir: &Path) {
            let mut fleet = Fleet::load(dir).unwrap();
            fleet.put(FleetPrinter {
                name: "K2 Plus".into(),
                link: Link::Lan {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    ports: self.ports,
                },
                key: None,
            });
            fleet.save(dir).unwrap();
        }
    }

    #[test]
    fn k2_queue_preserves_cfs_mapping_requires_approval_and_never_uses_job_queue() {
        let dir = TempDir::new("k2-cfs");
        dir.write_file("plate.gcode.3mf", &painted_3mf());
        let k2 = FakeK2::start(json!({"T0": "T1A", "T1": "T1B"}));
        k2.save_in_fleet(&dir.0);

        let added = add_plate(
            &dir.0,
            QueueAddRequest {
                printer: "K2 Plus".into(),
                file: "plate.gcode.3mf".into(),
                name: None,
                estimate_secs: None,
                thumbnail: Some("javascript:alert(1)".into()),
                mappings: vec![
                    PlateSlotMapping {
                        tool: 0,
                        box_id: Some(1),
                        slot_id: Some(0),
                    },
                    PlateSlotMapping {
                        tool: 1,
                        box_id: Some(1),
                        slot_id: Some(1),
                    },
                ],
                use_spool_holder: false,
                skip_self_test: false,
                waste: WasteReduction::default(),
            },
        )
        .unwrap();
        assert_eq!(added.items.len(), 1);
        assert_eq!(added.items[0].estimate_secs, Some(1800));
        assert_eq!(added.items[0].thumbnail, None);
        let item_id = added.items[0].id.clone();

        // Prepare opens the approval card with CFS mappings + physical bed-clear check;
        // nothing is started yet.
        let card = prepare_start(&dir.0, "K2 Plus", &item_id).unwrap();
        assert!(card.can_start);
        let card_id = card.card_id.expect("expected approval card");
        assert!(card
            .mappings
            .iter()
            .any(|m| m.tool == 0 && m.slot_label == "A1"));
        assert!(card
            .mappings
            .iter()
            .any(|m| m.tool == 1 && m.slot_label == "A2"));
        assert!(card
            .checks
            .iter()
            .any(|c| c.what == "Build plate" && c.detail.contains("clean and empty")));
        assert_eq!(k2.heard.lock().unwrap().len(), 0);

        // Cancel leaves the plate queued and sends nothing.
        let after_cancel = cancel_approval(&dir.0, "K2 Plus", &item_id, Some(card_id)).unwrap();
        assert_eq!(after_cancel.items[0].state, QueueItemState::Queued);
        assert_eq!(k2.heard.lock().unwrap().len(), 0);

        // Re-prepare and approve: sends colorMatch + multiColorPrint via :9999, never job_queue.
        let card2 = prepare_start(&dir.0, "K2 Plus", &item_id).unwrap();
        let fast = Pace {
            match_to_start: Duration::from_millis(10),
            confirm: Duration::from_millis(50),
            ..Pace::default()
        };
        let approved =
            approve_start_with_pace(&dir.0, "K2 Plus", &item_id, card2.card_id.unwrap(), fast)
                .unwrap();
        assert!(approved.start.confirmed);
        assert_eq!(approved.queue.items[0].state, QueueItemState::Printing);
        let heard = k2.heard.lock().unwrap();
        assert!(heard.iter().any(|h| h.contains("colorMatch")));
        assert!(heard.iter().any(|h| h.contains("multiColorPrint")));
        drop(heard);
        let mr_paths = k2.mr_paths.lock().unwrap();
        assert!(mr_paths.iter().all(|p| !p.contains("job_queue")));
    }

    #[test]
    fn observe_emits_single_bed_cooled_notice_after_finish() {
        let dir = TempDir::new("observe-cool");
        dir.write_file("a.gcode", SAMPLE_GCODE);
        dir.write_file("b.gcode", SAMPLE_GCODE);
        set_cooldown_prefs(
            &dir.0,
            CooldownPrefs {
                enabled: true,
                threshold_c: Some(30.0),
            },
        )
        .unwrap();
        let q = add_plate(
            &dir.0,
            QueueAddRequest {
                printer: "Workshop".into(),
                file: "a.gcode".into(),
                name: None,
                estimate_secs: None,
                thumbnail: None,
                mappings: Vec::new(),
                use_spool_holder: false,
                skip_self_test: false,
                waste: WasteReduction::default(),
            },
        )
        .unwrap();
        let first_id = q.items[0].id.clone();
        let q = add_plate(
            &dir.0,
            QueueAddRequest {
                printer: "Workshop".into(),
                file: "b.gcode".into(),
                name: None,
                estimate_secs: None,
                thumbnail: None,
                mappings: Vec::new(),
                use_spool_holder: false,
                skip_self_test: false,
                waste: WasteReduction::default(),
            },
        )
        .unwrap();
        let second_id = q.items[1].id.clone();
        with_store(&dir.0, |store| {
            store.mark_started_after_approval("Workshop", &first_id)?;
            Ok(((), true))
        })
        .unwrap();

        let (view_hot, notice_hot) = observe_printer(
            &dir.0,
            "Workshop",
            QueueTelemetryInput {
                reachable: true,
                state: Some("finished".into()),
                bed_temp_c: Some(60.0),
                file: Some("a.gcode".into()),
                message: None,
            },
        )
        .unwrap();
        assert!(notice_hot.is_none());
        assert_eq!(view_hot.phase, QueuePhase::FinishedCooling);

        let (view_cool, notice_cool) = observe_printer(
            &dir.0,
            "Workshop",
            QueueTelemetryInput {
                reachable: true,
                state: Some("idle".into()),
                bed_temp_c: Some(29.0),
                file: None,
                message: None,
            },
        )
        .unwrap();
        let notice = notice_cool.expect("expected one bed cooled notice");
        assert_eq!(
            notice.key,
            format!("plate-queue:Workshop:{second_id}:cooled")
        );
        assert_eq!(view_cool.phase, QueuePhase::ReadyForNextPlate);
        assert_eq!(
            view_cool.status_line,
            "Bed cooled to 29 °C, ready for the next plate"
        );

        let (_, notice_repeat) = observe_printer(
            &dir.0,
            "Workshop",
            QueueTelemetryInput {
                reachable: true,
                state: Some("idle".into()),
                bed_temp_c: Some(25.0),
                file: None,
                message: None,
            },
        )
        .unwrap();
        assert!(notice_repeat.is_none());
    }
}
