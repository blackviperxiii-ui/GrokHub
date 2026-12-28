//! Tier-2 edits of non-RFID CFS spools. Preparing a card writes nothing; one
//! approval consumes the card and sends the edit once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use nyx_core::creality::{
    modify_material, Fleet, Link, MaterialDraft, MaterialEdit, Pace, SlotRef,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{capabilities, ShellState};

struct Pending {
    printer: String,
    config_dir: PathBuf,
    draft: MaterialDraft,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);
const MAX_PENDING: usize = 32;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareRequest {
    printer: String,
    box_id: i64,
    slot_id: i64,
    edit: MaterialEdit,
    /// What the tray showed when the user opened the editor.
    expected: ExpectedSlot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpectedSlot {
    state: String,
    material: String,
    name: String,
    color: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalCard {
    id: String,
    tier: u8,
    printer: String,
    address: String,
    box_id: i64,
    slot_id: i64,
    previous_material: String,
    previous_name: String,
    previous_color: Option<String>,
    edit: MaterialEdit,
    wire_color: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    confirmed: bool,
}

fn target(config_dir: &Path, printer: &str) -> Result<nyx_core::creality::Target, String> {
    let fleet = Fleet::load(config_dir)?;
    let (_, target) = fleet
        .known(config_dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(printer))
        .ok_or_else(|| "That printer isn't in the saved fleet.".to_string())?;
    if matches!(target.link, Link::Usb { .. }) {
        return Err("CFS spools are edited over the printer's network connection.".into());
    }
    Ok(target)
}

fn pending() -> Result<std::sync::MutexGuard<'static, HashMap<String, Pending>>, String> {
    PENDING
        .lock()
        .map_err(|_| "Couldn't read the spool approval cards.".to_string())
}

fn require() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

fn prepare(config_dir: &Path, request: PrepareRequest) -> Result<ApprovalCard, String> {
    let target = target(config_dir, &request.printer)?;
    let at = SlotRef {
        box_id: request.box_id,
        slot_id: request.slot_id,
    };
    let draft = MaterialDraft::prepare(target, at, request.edit).map_err(|e| e.to_string())?;
    let before = draft.before();
    let expected = &request.expected;
    if format!("{:?}", before.state).to_ascii_lowercase() != expected.state
        || before.material != expected.material
        || before.name != expected.name
        || before.color != expected.color
    {
        return Err(
            "The spool changed since the tray was shown. Check the tray and edit it again.".into(),
        );
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = format!("cfs-{nonce:x}-{:x}", NEXT.fetch_add(1, Ordering::Relaxed));
    let address = match &draft.target().link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { .. } => String::new(),
    };
    let card = ApprovalCard {
        id: id.clone(),
        tier: 2,
        printer: request.printer.clone(),
        address,
        box_id: at.box_id,
        slot_id: at.slot_id,
        previous_material: before.material.clone(),
        previous_name: before.name.clone(),
        previous_color: before.color.clone(),
        edit: draft.edit().clone(),
        wire_color: draft.edit().wire_color(),
    };
    let mut cards = pending()?;
    cards.retain(|_, p| !p.draft.expired());
    if cards.len() >= MAX_PENDING {
        return Err(
            "Too many spool edits are waiting for approval. Close one and try again.".into(),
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

fn approve(config_dir: &Path, id: &str) -> Result<EditResult, String> {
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
            "The saved printer changed since the card was up. Edit the spool again.".into(),
        );
    }
    let permit = card.draft.approve().map_err(|e| e.to_string())?;
    let sent = modify_material(permit, Pace::default().confirm).map_err(|e| e.to_string())?;
    Ok(EditResult {
        confirmed: sent.confirmed,
    })
}

#[tauri::command]
pub(crate) async fn cfs_tray_prepare(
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
pub(crate) async fn cfs_tray_approve(
    state: State<'_, ShellState>,
    id: String,
) -> Result<EditResult, String> {
    require()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || approve(&dir, &id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn cfs_tray_discard(state: State<'_, ShellState>, id: String) -> Result<(), String> {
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
