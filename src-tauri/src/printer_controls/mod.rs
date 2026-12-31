//! Controls on the Printers tab. Preparing a card writes nothing; approving it
//! consumes the card and sends its control once. The tab approves a tier 1 card
//! with the click that asked for it, and shows a tier 2 card for a second tap.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use nyx_core::creality::{act, Action, Axes, ControlDraft, Fan, Fleet, Link, Pace, Target};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{capabilities, ShellState};

struct Pending {
    printer: String,
    config_dir: PathBuf,
    draft: ControlDraft,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);
const MAX_PENDING: usize = 32;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeAxes {
    All,
    Xy,
    Z,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanKind {
    Part,
    Aux,
    Case,
}

impl From<FanKind> for Fan {
    fn from(kind: FanKind) -> Self {
        match kind {
            FanKind::Part => Self::Part,
            FanKind::Aux => Self::Aux,
            FanKind::Case => Self::Case,
        }
    }
}

/// Only the controls the Printers tab offers. No raw G-code.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    // Empty struct variants reject unknown fields; unit variants would ignore them.
    Pause {},
    Resume {},
    Cancel {},
    Temps {
        nozzle: Option<f32>,
        bed: Option<f32>,
        chamber: Option<f32>,
    },
    Light {
        on: bool,
    },
    Fan {
        fan: FanKind,
        percent: u8,
    },
    Speed {
        percent: u16,
    },
    Flow {
        percent: u16,
    },
    Home {
        axes: HomeAxes,
    },
    ExcludeObject {
        name: String,
    },
}

impl From<Control> for Action {
    fn from(control: Control) -> Self {
        match control {
            Control::Pause {} => Self::Pause,
            Control::Resume {} => Self::Resume,
            Control::Cancel {} => Self::Cancel,
            Control::Temps {
                nozzle,
                bed,
                chamber,
            } => Self::Temps {
                nozzle,
                bed,
                chamber,
            },
            Control::Light { on } => Self::Light(on),
            Control::Fan { fan, percent } => Self::Fan {
                fan: fan.into(),
                percent,
            },
            Control::Speed { percent } => Self::Speed { percent },
            Control::Flow { percent } => Self::Flow { percent },
            Control::Home { axes } => Self::Home(match axes {
                HomeAxes::All => Axes::All,
                HomeAxes::Xy => Axes::Xy,
                HomeAxes::Z => Axes::Z,
            }),
            Control::ExcludeObject { name } => Self::ExcludeObject(name),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareRequest {
    printer: String,
    control: Control,
    /// What the Printers tab showed when the user picked the control.
    state: String,
    file: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalCard {
    id: String,
    tier: u8,
    printer: String,
    address: String,
    title: String,
    details: Vec<String>,
    confirm: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlResult {
    confirmed: bool,
}

fn target(config_dir: &Path, printer: &str) -> Result<Target, String> {
    let fleet = Fleet::load(config_dir)?;
    let (_, target) = fleet
        .known(config_dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(printer))
        .ok_or_else(|| "That printer isn't in the saved fleet.".to_string())?;
    if matches!(target.link, Link::Usb { .. }) {
        return Err("The Printers tab controls printers over the network.".into());
    }
    Ok(target)
}

fn address(target: &Target) -> String {
    match &target.link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { path } => path.display().to_string(),
    }
}

fn pending() -> Result<MutexGuard<'static, HashMap<String, Pending>>, String> {
    PENDING
        .lock()
        .map_err(|_| "Couldn't read the printer approval cards.".to_string())
}

fn require() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

/// Tier 2 is for what can't be undone in a running print. Everything else is
/// harmless enough for one click.
fn tier(action: &Action) -> u8 {
    match action {
        Action::Pause
        | Action::Resume
        | Action::Temps { .. }
        | Action::Light(_)
        | Action::Fan { .. }
        | Action::Speed { .. }
        | Action::Flow { .. }
        | Action::Home(_) => 1,
        // ControlDraft::prepare refuses jogs and G-code here.
        Action::Cancel | Action::ExcludeObject(_) | Action::Jog { .. } | Action::Gcode(_) => 2,
    }
}

fn describe(draft: &ControlDraft) -> (String, Vec<String>, &'static str) {
    let t = &draft.seen().telemetry;
    let mut details = vec![format!("Printer state: {}", t.state.label())];
    if t.state.busy() {
        if let Some(file) = &t.file {
            details.push(format!("Print: {file}"));
        }
    }
    let (title, confirm) = match draft.action() {
        Action::Pause => ("Pause the print?".to_string(), "Pause print"),
        Action::Resume => ("Resume the print?".to_string(), "Resume print"),
        Action::Cancel => {
            details.push("The print stops for good and can't be resumed.".into());
            ("Cancel the print?".to_string(), "Cancel print")
        }
        Action::Temps {
            nozzle,
            bed,
            chamber,
        } => {
            for (name, asked, have) in [
                ("Nozzle", nozzle, t.nozzle),
                ("Bed", bed, t.bed),
                ("Chamber", chamber, t.chamber),
            ] {
                if let Some(asked) = asked {
                    let before = have
                        .map(|h| format!("{:.0} °C", h.target))
                        .unwrap_or_else(|| "unknown".into());
                    if *asked == 0.0 {
                        details.push(format!("{name}: {before} → off"));
                    } else {
                        details.push(format!("{name}: {before} → {asked:.0} °C"));
                    }
                }
            }
            ("Set temperatures?".to_string(), "Set temperatures")
        }
        Action::Light(true) => ("Turn the light on?".to_string(), "Turn light on"),
        Action::Light(false) => ("Turn the light off?".to_string(), "Turn light off"),
        Action::Fan { fan, percent } => {
            let label = match fan {
                Fan::Part => "Part fan",
                Fan::Aux => "Aux fan",
                Fan::Case => "Chamber fan",
            };
            details.push(format!("{label}: {percent}%"));
            (format!("Set {label} to {percent}%?"), "Set fan")
        }
        Action::Speed { percent } => {
            details.push(format!("Print speed: {percent}%"));
            (format!("Set print speed to {percent}%?"), "Set speed")
        }
        Action::Flow { percent } => {
            details.push(format!("Flow: {percent}%"));
            (format!("Set flow to {percent}%?"), "Set flow")
        }
        Action::Home(axes) => {
            details.push("The printer will move. Check that the build plate is clear.".into());
            let title = match axes {
                Axes::All => "Home all axes?",
                Axes::Xy => "Home X and Y?",
                Axes::Z => "Home Z?",
            };
            (title.to_string(), "Home")
        }
        Action::ExcludeObject(name) => {
            details.push(format!("Object: {name}"));
            details.push(
                "The printer skips this object for the rest of the print. Other objects continue."
                    .into(),
            );
            ("Exclude this object?".to_string(), "Exclude object")
        }
        // ControlDraft::prepare refuses these.
        Action::Jog { .. } | Action::Gcode(_) => ("Send this control?".to_string(), "Send"),
    };
    (title, details, confirm)
}

fn prepare(config_dir: &Path, request: PrepareRequest) -> Result<ApprovalCard, String> {
    let target = target(config_dir, &request.printer)?;
    let draft = ControlDraft::prepare(
        target,
        request.control.into(),
        &request.state,
        request.file.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let (title, details, confirm) = describe(&draft);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = format!(
        "control-{nonce:x}-{:x}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let card = ApprovalCard {
        id: id.clone(),
        tier: tier(draft.action()),
        printer: request.printer.clone(),
        address: address(draft.target()),
        title,
        details,
        confirm: confirm.into(),
    };
    let mut cards = pending()?;
    cards.retain(|_, p| !p.draft.expired());
    if cards.len() >= MAX_PENDING {
        return Err(
            "Too many printer controls are waiting for approval. Close one and try again.".into(),
        );
    }
    cards.insert(
        id,
        Pending {
            printer: request.printer,
            config_dir: config_dir.to_path_buf(),
            draft,
        },
    );
    Ok(card)
}

/// One control at a time for each printer address.
struct Running(String);

impl Running {
    fn begin(address: String) -> Result<Self, String> {
        let mut running = RUNNING
            .lock()
            .map_err(|_| "Couldn't check for a running printer control.".to_string())?;
        if !running.insert(address.clone()) {
            return Err(
                "Nothing was sent to the printer: another control is still running on it.".into(),
            );
        }
        Ok(Self(address))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut running) = RUNNING.lock() {
            running.remove(&self.0);
        }
    }
}

fn approve(config_dir: &Path, id: &str, pace: Pace) -> Result<ControlResult, String> {
    // Take the card out before doing anything else: one card, one attempt.
    let card = {
        let mut cards = pending()?;
        match cards.get(id) {
            Some(card) if card.config_dir == config_dir => cards.remove(id),
            _ => None,
        }
    }
    .ok_or_else(|| "This approval card was already used or closed.".to_string())?;
    let now = target(config_dir, &card.printer)?;
    if &now != card.draft.target() {
        return Err(
            "The saved printer changed since the card was up. Check the printer and ask again."
                .into(),
        );
    }
    let _running = Running::begin(address(&now))?;
    let permit = card.draft.approve().map_err(|e| e.to_string())?;
    let sent = act(permit, pace, &|| false).map_err(|e| e.to_string())?;
    Ok(ControlResult {
        confirmed: sent.confirmed,
    })
}

#[tauri::command]
pub(crate) async fn printer_control_prepare(
    state: State<'_, ShellState>,
    request: PrepareRequest,
) -> Result<ApprovalCard, String> {
    require()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || prepare(&dir, request))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn printer_control_approve(
    state: State<'_, ShellState>,
    id: String,
) -> Result<ControlResult, String> {
    require()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || approve(&dir, &id, Pace::default()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn printer_control_discard(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(), String> {
    require()?;
    let mut cards = pending()?;
    if cards
        .get(&id)
        .is_some_and(|card| card.config_dir == state.config_dir)
    {
        cards.remove(&id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    use nyx_core::creality::{FleetPrinter, Ports};
    use serde_json::json;

    #[test]
    fn approval_card_is_single_use_and_bound_to_the_saved_printer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let writes = Arc::new(Mutex::new(Vec::<String>::new()));
        let heard = writes.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                let (code, body) = if line.starts_with("GET /server/info ") {
                    (200, json!({"result": {"klippy_state": "ready"}}))
                } else if line.starts_with("GET /printer/objects/query?") {
                    (
                        200,
                        json!({"result": {"status": {
                            "webhooks": {"state": "ready"},
                            "print_stats": {"state": "printing", "filename": "two-parts.gcode"},
                            "extruder": {"temperature": 200.0, "target": 200.0},
                            "gcode_move": {"speed_factor": 1.0, "extrude_factor": 1.0},
                            "fan": {"speed": 0.5},
                            "exclude_object": {
                                "objects": [{"name": "LEFT"}, {"name": "RIGHT"}],
                                "excluded_objects": []
                            }
                        }}}),
                    )
                } else if line.starts_with("POST ") {
                    heard.lock().unwrap().push(line.trim().to_string());
                    (500, json!({"error": "failed"}))
                } else {
                    (404, json!({}))
                };
                let body = body.to_string();
                let _ = write!(
                    &stream,
                    "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "printer-controls-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |moonraker: u16| {
            let mut fleet = Fleet::default();
            fleet.put(FleetPrinter {
                name: "my-printer".into(),
                link: Link::Lan {
                    ip: "127.0.0.1".parse().unwrap(),
                    ports: Ports {
                        web: 1,
                        moonraker,
                        stock: 1,
                        halot: 1,
                        octoprint: 1,
                    },
                },
                key: None,
            });
            fleet.save(&dir).unwrap();
        };
        save(port);
        let request = |control: serde_json::Value| -> PrepareRequest {
            serde_json::from_value(json!({
                "printer": "my-printer",
                "control": control,
                "state": "printing",
                "file": "two-parts.gcode"
            }))
            .unwrap()
        };

        assert!(
            serde_json::from_value::<Control>(json!({"kind": "gcode", "code": "G28"})).is_err()
        );
        assert!(
            serde_json::from_value::<Control>(json!({"kind": "pause", "extra": true})).is_err()
        );
        assert!(serde_json::from_value::<Control>(
            json!({"kind": "fan", "fan": "part", "percent": 50, "extra": 1})
        )
        .is_err());

        let card = prepare(&dir, request(json!({"kind": "cancel"}))).unwrap();
        assert_eq!(card.tier, 2);
        assert_eq!(card.title, "Cancel the print?");
        assert!(card.details.contains(&"Print: two-parts.gcode".to_string()));
        assert!(writes.lock().unwrap().is_empty());

        let other = dir.join("other");
        assert!(approve(&other, &card.id, Pace::default()).is_err());
        assert!(writes.lock().unwrap().is_empty());

        let failed = approve(&dir, &card.id, Pace::default()).unwrap_err();
        assert!(failed.contains("It may have run"), "{failed}");
        assert_eq!(writes.lock().unwrap().len(), 1);
        let again = approve(&dir, &card.id, Pace::default()).unwrap_err();
        assert_eq!(again, "This approval card was already used or closed.");
        assert_eq!(writes.lock().unwrap().len(), 1);

        for (control, tier) in [
            (json!({"kind": "pause"}), 1),
            (
                json!({"kind": "temps", "nozzle": 210.0, "bed": null, "chamber": null}),
                1,
            ),
            (json!({"kind": "fan", "fan": "part", "percent": 75}), 1),
            (json!({"kind": "speed", "percent": 125}), 1),
            (json!({"kind": "flow", "percent": 95}), 1),
            (json!({"kind": "exclude_object", "name": "LEFT"}), 2),
        ] {
            let card = prepare(&dir, request(control)).unwrap();
            assert_eq!(card.tier, tier, "{}", card.confirm);
            PENDING.lock().unwrap().remove(&card.id);
        }
        for action in [
            Action::Resume,
            Action::Light(false),
            Action::Fan {
                fan: Fan::Part,
                percent: 50,
            },
            Action::Speed { percent: 100 },
            Action::Flow { percent: 100 },
            Action::Home(Axes::All),
        ] {
            assert_eq!(tier(&action), 1, "{action:?}");
        }

        let card = prepare(&dir, request(json!({"kind": "pause"}))).unwrap();
        save(1);
        let changed = approve(&dir, &card.id, Pace::default()).unwrap_err();
        assert!(changed.contains("saved printer changed"), "{changed}");
        assert_eq!(writes.lock().unwrap().len(), 1);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
