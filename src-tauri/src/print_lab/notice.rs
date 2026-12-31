//! A Print Lab alert on its way to the bell, the toasts and the desktop
//! notification. Printer polls and the vision failure guard both build one,
//! so every alert takes the same road whatever raised it.

use nyx_core::print_alerts::{self as pa, AlertKind, AlertResult};
use serde::Serialize;

/// The page's event for the bell and the toasts.
pub const PRINT_NOTICE_EVENT: &str = "print-lab://notice";

/// What happened at the printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PrintAlert {
    /// The printer reported an error.
    Failed,
    /// The vision failure guard saw a likely failed print.
    Vision,
    /// The printer ran out of filament.
    Filament,
    Finished,
    /// The print stalled: paused and waiting.
    Paused,
    /// The bed cooled to the user's threshold for the next queued plate.
    BedCooled,
    /// Opt-in heads-up: a mapped spool looks short for this slice.
    LowFilament,
}

/// How loudly the page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Priority {
    Critical,
    High,
}

impl PrintAlert {
    pub fn priority(self) -> Priority {
        match self {
            // Safety-critical: failure, vision guard, filament runout, stalled print.
            Self::Failed | Self::Vision | Self::Filament | Self::Paused => Priority::Critical,
            Self::Finished | Self::BedCooled | Self::LowFilament => Priority::High,
        }
    }

    /// Safety-critical Print Lab alerts that may break through Nyx DND / Quiet Hours
    /// when the override is on (vision, failure, stalled, filament runout).
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Vision | Self::Filament | Self::Paused
        )
    }
}

impl From<AlertKind> for PrintAlert {
    fn from(kind: AlertKind) -> Self {
        match kind {
            AlertKind::Finished => Self::Finished,
            AlertKind::Failed => Self::Failed,
            AlertKind::Paused => Self::Paused,
            AlertKind::Filament => Self::Filament,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintNotice {
    /// One alert, one key: a repeat of the same alert carries the same key.
    pub key: String,
    pub alert: PrintAlert,
    pub priority: Priority,
    /// The printer's name, for the Open Print Lab link. Empty when unnamed.
    pub printer: String,
    pub title: String,
    pub body: String,
}

impl PrintNotice {
    /// A printer poll's alert (finished, failed, paused, out of filament).
    pub fn from_alert(result: &AlertResult) -> Self {
        let printer = result.status.name.trim().to_string();
        let mut body = result.status.progress_line();
        if let Some(message) = result
            .status
            .message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            body = format!("{body} · {message}");
        }
        let alert = PrintAlert::from(result.kind);
        Self {
            key: pa::dedupe_key(&result.printer_key, result.kind),
            alert,
            priority: alert.priority(),
            title: result.kind.title(&printer),
            printer,
            body,
        }
    }

    /// The vision failure guard's alert `alert_id` in `session`.
    pub fn vision(printer: &str, session: &str, alert_id: u64) -> Self {
        let printer = printer.trim().to_string();
        let name = if printer.is_empty() {
            "your printer"
        } else {
            &printer
        };
        Self {
            key: format!("vision:{session}:{alert_id}"),
            alert: PrintAlert::Vision,
            priority: PrintAlert::Vision.priority(),
            title: format!("Possible print failure on {name}"),
            body: "Open Print Lab to check the printer. The print continues until you pause it."
                .into(),
            printer,
        }
    }

    /// Opt-in heads-up before print start when a mapped spool looks short.
    pub fn low_filament(printer: &str, body: &str) -> Self {
        let printer = printer.trim().to_string();
        Self {
            key: format!("low-filament:{printer}:{body}"),
            alert: PrintAlert::LowFilament,
            priority: PrintAlert::LowFilament.priority(),
            title: if printer.is_empty() {
                "Low filament".into()
            } else {
                format!("Low filament on {printer}")
            },
            body: body.to_string(),
            printer,
        }
    }

    /// One-shot alert when a printer's bed cools to the user's threshold for the next queued plate.
    pub fn bed_cooled(printer: &str, item_id: &str, item_name: &str, bed_temp_c: f32) -> Self {
        let printer = printer.trim().to_string();
        let name = if printer.is_empty() {
            "Your printer"
        } else {
            &printer
        };
        let temp = bed_temp_c.round() as i32;
        Self {
            key: format!("plate-queue:{printer}:{item_id}:cooled"),
            alert: PrintAlert::BedCooled,
            priority: PrintAlert::BedCooled.priority(),
            title: format!("{name}: bed cooled to {temp} °C"),
            body: format!(
                "Ready for the next plate: {item_name}. Open Print Lab to review and start."
            ),
            printer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::print_alerts::{PrintState, PrinterKind, PrinterStatus};

    fn result(kind: AlertKind, state: PrintState, message: Option<&str>) -> AlertResult {
        AlertResult {
            kind,
            printer_key: "192.168.1.50:7125".into(),
            status: PrinterStatus {
                name: "voron".into(),
                kind: PrinterKind::Moonraker,
                state,
                progress_pct: Some(42.0),
                eta_secs: None,
                filename: Some("benchy.gcode".into()),
                message: message.map(str::to_string),
                camera_path: None,
                cancelled: false,
            },
            camera_enabled: false,
        }
    }

    #[test]
    fn a_failed_print_is_a_critical_notice_keyed_like_its_pulse_card() {
        let failed = result(
            AlertKind::Failed,
            PrintState::Error,
            Some("Thermal runaway"),
        );
        let notice = PrintNotice::from_alert(&failed);
        assert_eq!(notice.key, "192.168.1.50:7125:failed");
        assert_eq!(notice.alert, PrintAlert::Failed);
        assert_eq!(notice.priority, Priority::Critical);
        assert_eq!(notice.printer, "voron");
        assert_eq!(notice.title, "voron print failed");
        assert_eq!(
            notice.body,
            format!("{} · Thermal runaway", failed.status.progress_line())
        );
        assert!(notice.alert.is_failure());
    }

    #[test]
    fn finished_stays_high_while_paused_and_runout_are_safety_critical() {
        let pick = |kind, state| PrintNotice::from_alert(&result(kind, state, None));
        let finished = pick(AlertKind::Finished, PrintState::Complete);
        assert_eq!(finished.title, "voron finished a print");
        assert_eq!(finished.priority, Priority::High);
        assert!(!finished.alert.is_failure());
        let paused = pick(AlertKind::Paused, PrintState::Paused);
        assert_eq!(paused.priority, Priority::Critical);
        assert!(paused.alert.is_failure());
        assert_eq!(paused.key, "192.168.1.50:7125:paused");
        let runout = pick(AlertKind::Filament, PrintState::Filament);
        assert_eq!(runout.title, "voron needs filament");
        assert_eq!(runout.priority, Priority::Critical);
        assert!(runout.alert.is_failure());
    }

    #[test]
    fn a_vision_alert_names_the_printer_and_goes_to_the_page_in_camel_case() {
        let notice = PrintNotice::vision(" K1 Max ", "vision-3", 7);
        assert_eq!(notice.key, "vision:vision-3:7");
        assert_eq!(notice.title, "Possible print failure on K1 Max");
        assert!(notice.alert.is_failure());
        assert_eq!(
            serde_json::to_value(&notice).unwrap(),
            serde_json::json!({
                "key": "vision:vision-3:7",
                "alert": "vision",
                "priority": "critical",
                "printer": "K1 Max",
                "title": "Possible print failure on K1 Max",
                "body": "Open Print Lab to check the printer. The print continues until you pause it.",
            })
        );
        assert_eq!(
            PrintNotice::vision("", "vision-1", 1).title,
            "Possible print failure on your printer"
        );
    }

    #[test]
    fn bed_cooled_notice_serializes_with_high_priority_and_non_failure_flag() {
        let notice = PrintNotice::bed_cooled(" Workshop ", "pq-1", "lid.gcode.3mf", 29.6);
        assert_eq!(notice.key, "plate-queue:Workshop:pq-1:cooled");
        assert_eq!(notice.alert, PrintAlert::BedCooled);
        assert_eq!(notice.priority, Priority::High);
        assert!(!notice.alert.is_failure());
        assert_eq!(
            serde_json::to_value(&notice).unwrap(),
            serde_json::json!({
                "key": "plate-queue:Workshop:pq-1:cooled",
                "alert": "bedCooled",
                "priority": "high",
                "printer": "Workshop",
                "title": "Workshop: bed cooled to 30 °C",
                "body": "Ready for the next plate: lid.gcode.3mf. Open Print Lab to review and start.",
            })
        );
    }
}
