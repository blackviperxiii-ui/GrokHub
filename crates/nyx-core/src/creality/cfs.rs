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
}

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
        Some(Self {
            boxes: rows.iter().filter_map(parse_box).collect(),
        })
    }

    pub fn slot(&self, at: SlotRef) -> Option<&Slot> {
        self.all().map(|(_, s)| s).find(|s| s.at == at)
    }

    /// Slots a CFS unit can feed from.
    pub fn feed_slots(&self) -> impl Iterator<Item = &Slot> {
        self.all()
            .filter(|(b, s)| b.kind == BoxKind::Cfs && s.state != SlotState::Empty)
            .map(|(_, s)| s)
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
