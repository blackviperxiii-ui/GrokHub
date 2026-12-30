//! The CFS (Creality's filament changer) as `boxsInfo` reports it.

use std::fmt;

use serde::Serialize;
use serde_json::Value;

use super::telemetry::num;

/// What a `materialBoxs` row is, from its `type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BoxKind {
    /// `type` 0 and 2: a CFS unit, which feeds the slots it lists.
    Cfs,
    /// `type` 1: the spool holder on the side of the printer.
    SpoolHolder,
    /// A `type` not seen before. Nothing is fed from one.
    Unknown,
}

/// What a slot holds, from its `state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SlotState {
    Empty,
    /// Someone typed in what is loaded; the remaining amount is a guess.
    Manual,
    /// Read from the spool's RFID tag.
    Rfid,
    /// The printer reports a loaded slot with a state not seen before.
    Unread,
}

/// What the printer shows for a filament its spool match gave no slot.
pub const UNMAPPED_MARK: &str = "--";

/// One slot's place: the printer's own box and slot numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct SlotRef {
    pub box_id: i64,
    pub slot_id: i64,
}

impl fmt::Display for SlotRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "box {} slot {}",
            self.box_id,
            self.slot_id.saturating_add(1)
        )
    }
}

impl SlotRef {
    /// Human-readable CFS slot label, e.g. `box 1 slot 0` -> `"A1"`, `slot 3` -> `"A4"`.
    pub fn label(self) -> String {
        let slot_num = self.slot_id.saturating_add(1);
        if (1..=26).contains(&self.box_id) && self.slot_id >= 0 {
            let letter = char::from(b'A' + (self.box_id - 1) as u8);
            format!("{letter}{slot_num}")
        } else {
            format!("B{}S{slot_num}", self.box_id)
        }
    }

    /// Creality wire slot code, e.g. `box 1 slot 0` -> `"T1A"`, `slot 3` -> `"T1D"`.
    pub fn t_code(self) -> String {
        if self.box_id >= 0 && (0..=25).contains(&self.slot_id) {
            let letter = char::from(b'A' + self.slot_id as u8);
            format!("T{}{letter}", self.box_id)
        } else {
            format!("T{}S{}", self.box_id, self.slot_id.saturating_add(1))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Slot {
    pub at: SlotRef,
    pub state: SlotState,
    /// As the printer says it, like `PLA` or `PETG`.
    pub material: String,
    pub name: String,
    /// `#RRGGBB`, lower case.
    pub color: Option<String>,
    /// Filament left, 0 to 100.
    pub percent: Option<f32>,
    pub min_temp: Option<f32>,
    pub max_temp: Option<f32>,
    /// The printer is feeding from this slot.
    pub selected: bool,
    /// `1` when the user or a slicer set the record; `0` when it hasn't been set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_status: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
}

impl Slot {
    /// Loaded, but the printer didn't identify the filament.
    pub fn unread(&self) -> bool {
        if self.state == SlotState::Empty {
            return false;
        }
        let material = self.material.trim().to_ascii_lowercase();
        self.state == SlotState::Unread
            || matches!(
                material.as_str(),
                "" | "0" | "-1" | "?" | "unknown" | "none"
            )
    }

    /// The mark the printer's own screen puts on a slot it has nothing to say
    /// about: `?` when it can't read the spool and `/` when the slot is empty.
    pub fn mark(&self) -> &'static str {
        match self.state {
            SlotState::Empty => "/",
            _ if self.unread() => "?",
            _ => "",
        }
    }

    /// A loaded non-RFID spool whose details the user should enter.
    pub fn needs_edit(&self) -> bool {
        self.state == SlotState::Manual
            && (self.edit_status == Some(0) || self.unread() || self.color.is_none())
    }
}

/// The CFS details a desktop view adds to each slot.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotDetails {
    pub vendor: String,
    pub edit_status: Option<i64>,
    pub needs_edit: bool,
    pub unread: bool,
    pub min_temp: Option<f32>,
    pub max_temp: Option<f32>,
}

impl From<&Slot> for SlotDetails {
    fn from(slot: &Slot) -> Self {
        Self {
            vendor: slot.vendor.clone(),
            edit_status: slot.edit_status,
            needs_edit: slot.needs_edit(),
            unread: slot.unread(),
            min_temp: slot.min_temp,
            max_temp: slot.max_temp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MaterialBox {
    pub id: i64,
    pub kind: BoxKind,
    /// As many as the printer lists; a unit does not always have four.
    pub slots: Vec<Slot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub humidity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Cfs {
    pub boxes: Vec<MaterialBox>,
}

impl Cfs {
    /// Read a `boxsInfo` value. `None` when it has no `materialBoxs`.
    pub(super) fn parse(boxs_info: &Value) -> Option<Self> {
        let rows = boxs_info.get("materialBoxs")?.as_array()?;
        let mut boxes: Vec<MaterialBox> = rows.iter().filter_map(parse_box).collect();
        // Beside a CFS, the external holder can report a spool that isn't there.
        // Printers without a CFS still use their holder as the only feed.
        if boxes.iter().any(|b| b.kind == BoxKind::Cfs) {
            for unit in boxes.iter_mut().filter(|b| b.kind == BoxKind::SpoolHolder) {
                for slot in &mut unit.slots {
                    slot.state = SlotState::Empty;
                    slot.material.clear();
                    slot.name.clear();
                    slot.vendor.clear();
                    slot.color = None;
                    slot.percent = None;
                    slot.min_temp = None;
                    slot.max_temp = None;
                    slot.selected = false;
                    slot.edit_status = None;
                }
            }
        }
        Some(Self { boxes })
    }

    pub fn slot(&self, at: SlotRef) -> Option<&Slot> {
        self.all().map(|(_, s)| s).find(|s| s.at == at)
    }

    /// Every slot of the CFS units, the empty ones too.
    pub fn cfs_slots(&self) -> impl Iterator<Item = &Slot> {
        self.all()
            .filter(|(b, _)| b.kind == BoxKind::Cfs)
            .map(|(_, s)| s)
    }

    /// Slots a CFS unit can feed from.
    pub fn feed_slots(&self) -> impl Iterator<Item = &Slot> {
        self.cfs_slots().filter(|s| s.state != SlotState::Empty)
    }

    /// What the spool holder has, when the printer lists one.
    pub fn spool_holder(&self) -> Option<&Slot> {
        self.all()
            .find(|(b, _)| b.kind == BoxKind::SpoolHolder)
            .map(|(_, s)| s)
    }

    /// Where the printer is feeding from now.
    pub fn selected(&self) -> Option<&Slot> {
        self.all().map(|(_, s)| s).find(|s| s.selected)
    }

    fn all(&self) -> impl Iterator<Item = (&MaterialBox, &Slot)> {
        self.boxes
            .iter()
            .flat_map(|b| b.slots.iter().map(move |s| (b, s)))
    }
}

fn parse_box(row: &Value) -> Option<MaterialBox> {
    let id = num(row.get("id")?)? as i64;
    let kind = match row.get("type").and_then(num) {
        Some(0.0 | 2.0) => BoxKind::Cfs,
        Some(1.0) => BoxKind::SpoolHolder,
        _ => BoxKind::Unknown,
    };
    let slots = row
        .get("materials")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| parse_slot(id, m))
        .collect();
    let temp = row
        .get("temp")
        .or_else(|| row.get("temperature"))
        .and_then(num)
        .map(|v| v as f32);
    let humidity = row
        .get("humidity")
        .or_else(|| row.get("dry"))
        .and_then(num)
        .map(|v| v as f32);
    let error = row
        .get("err")
        .and_then(super::stock::format_error)
        .or_else(|| super::stock::format_error(row));
    Some(MaterialBox {
        id,
        kind,
        slots,
        temp,
        humidity,
        error,
    })
}

fn parse_slot(box_id: i64, m: &Value) -> Option<Slot> {
    let slot_id = num(m.get("id")?)? as i64;
    let text = |key: &str| {
        m.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let state = match m.get("state").and_then(num) {
        Some(1.0) => SlotState::Manual,
        Some(2.0) => SlotState::Rfid,
        // Only 0 says the slot is empty. Any other state still holds filament.
        Some(n) if n != 0.0 => SlotState::Unread,
        _ => SlotState::Empty,
    };
    Some(Slot {
        at: SlotRef { box_id, slot_id },
        state,
        material: text("type"),
        name: text("name"),
        color: color(&text("color")),
        percent: m
            .get("percent")
            .and_then(num)
            .filter(|p| (0.0..=100.0).contains(p))
            .map(|p| p as f32),
        min_temp: m.get("minTemp").and_then(num).map(|t| t as f32),
        max_temp: m.get("maxTemp").and_then(num).map(|t| t as f32),
        selected: m.get("selected").and_then(num) == Some(1.0),
        edit_status: m.get("editStatus").and_then(num).map(|v| v as i64),
        vendor: text("vendor"),
    })
}

/// `#RRGGBB` from the forms seen on the wire: `#0RRGGBB` (seven digits, a
/// leading zero), `#RRGGBBAA` and plain `#RRGGBB`.
pub(super) fn color(raw: &str) -> Option<String> {
    let hex = raw.trim().trim_start_matches('#');
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let six = match hex.len() {
        6 => hex,
        7 => hex.strip_prefix('0')?,
        8 => &hex[..6],
        _ => return None,
    };
    Some(format!("#{}", six.to_ascii_lowercase()))
}

/// The materials a CFS unit feeds. TPU goes through the side feed.
pub const CFS_MATERIALS: [&str; 6] = ["PLA", "PETG", "ABS", "ASA", "PET", "PLA-CF"];

/// What the user wants a non-RFID spool to say.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialEdit {
    pub material: String,
    pub vendor: String,
    pub name: String,
    /// `#RRGGBB`, as a color picker gives it.
    pub color: String,
    pub min_temp: f64,
    pub max_temp: f64,
}

impl MaterialEdit {
    /// Trim and check every field before a card shows it.
    pub fn validated(mut self) -> Result<Self, String> {
        self.material = self.material.trim().to_ascii_uppercase();
        self.vendor = self.vendor.trim().to_string();
        self.name = self.name.trim().to_string();
        self.color = self.color.trim().to_ascii_lowercase();
        if !CFS_MATERIALS.contains(&self.material.as_str()) {
            return Err(format!(
                "Choose a CFS material: {}.",
                CFS_MATERIALS.join(", ")
            ));
        }
        for (what, value) in [("vendor", &self.vendor), ("name", &self.name)] {
            if value.is_empty() || value.chars().count() > 64 || value.chars().any(char::is_control)
            {
                return Err(format!(
                    "Give the filament a {what} of 1 to 64 characters without control characters."
                ));
            }
        }
        let hex = self.color.strip_prefix('#').unwrap_or("");
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Give the color as #RRGGBB.".into());
        }
        if !(100.0..=350.0).contains(&self.min_temp)
            || !(100.0..=350.0).contains(&self.max_temp)
            || self.min_temp > self.max_temp
        {
            return Err(
                "Give temperatures from 100 to 350 °C, with the minimum no higher than the maximum."
                    .into(),
            );
        }
        Ok(self)
    }

    /// The printer's color: `#0RRGGBB`.
    pub fn wire_color(&self) -> String {
        format!(
            "#0{}",
            self.color.trim_start_matches('#').to_ascii_lowercase()
        )
    }

    /// Whether a later read shows this edit.
    pub(super) fn matches(&self, slot: &Slot) -> bool {
        slot.state == SlotState::Manual
            && slot.material.eq_ignore_ascii_case(&self.material)
            && slot.name == self.name
            && slot.color.as_deref() == Some(self.color.as_str())
    }
}

/// The slot the user may edit: one loaded, non-RFID spool in a CFS unit.
pub(super) fn editable_slot(cfs: &Cfs, at: SlotRef) -> Result<&Slot, String> {
    let mut found = cfs
        .boxes
        .iter()
        .flat_map(|b| b.slots.iter().map(move |s| (b, s)))
        .filter(|(_, s)| s.at == at);
    let (unit, slot) = found
        .next()
        .ok_or_else(|| format!("the printer didn't report {at}"))?;
    if found.next().is_some() {
        return Err(format!("the printer reported {at} more than once"));
    }
    if unit.kind != BoxKind::Cfs {
        return Err("only slots in a CFS unit can be edited".into());
    }
    match slot.state {
        SlotState::Manual => Ok(slot),
        SlotState::Rfid => Err(format!("{at} holds an RFID spool, which is read only")),
        SlotState::Empty => Err(format!("{at} is empty. Load a spool first")),
        SlotState::Unread => Err(format!(
            "{at} is loaded but wasn't read. Rescan it on the printer first"
        )),
    }
}

/// Two reads describe the same spool. The remaining amount may change while
/// the spool stays the same.
pub(super) fn same_spool(a: &Slot, b: &Slot) -> bool {
    a.at == b.at
        && a.state == b.state
        && a.material == b.material
        && a.name == b.name
        && a.vendor == b.vendor
        && a.color == b.color
        && a.edit_status == b.edit_status
        && a.min_temp == b.min_temp
        && a.max_temp == b.max_temp
}
