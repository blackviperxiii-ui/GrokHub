//! Home Command Center backend aggregator and instant snapshot persistence.
//!
//! Provides one read-only aggregate command returning Needs Attention,
//! Live/In-Motion, What's New/Changed/Ideas, and quick-action metadata, plus
//! atomic `home_snapshot.json` persistence for stale-while-revalidate cold
//! start first paint. Never writes to any source store and never opens USB
//! printers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::anticipation;
use nyx_core::creality::Fleet;
use nyx_core::home::updates::{Drivers, Found, Sources as UpdateSources};
use nyx_core::home::Tone;
use nyx_core::model_drop;
use nyx_core::print_alerts;
use nyx_core::pulse_writer::write_atomic;
use nyx_core::text_quality;
use nyx_core::update_feed::{UpdateCard, UpdateStatus};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::agent::UiEvent;
use crate::capabilities;
use crate::home_tiles;
use crate::inbox::{self, Decision};
use crate::print_lab::{self, FleetCard, FleetView, TelemetryView};
use crate::shell_update::{self, UpdatePhase, UpdateView};
use crate::workboard::{self, Lane, Page as WorkboardPage};
use crate::{bg_runs, helper_asks, home_updates, off_main, pulse, run_resume, ShellState};

pub const SNAPSHOT_FILE: &str = "home_snapshot.json";
pub const SNAPSHOT_VERSION: u32 = 1;
const SNAPSHOT_CAP: u64 = 4 * 1024 * 1024;
const MAX_LAN_PRINTER_PROBES: usize = 4;
/// What's New cards Home shows at once. The snapshot carries all of them,
/// because Home skips the ones already seen there and Pulse still lists them.
const VISIBLE_DIGEST_ITEMS: usize = 6;

static SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeCenterSnapshot {
    pub version: u32,
    pub updated_at_ms: u64,
    pub stale: bool,
    pub payload: HomeCenterPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeCenterPayload {
    pub needs_attention: NeedsAttentionSection,
    pub live: LiveSection,
    pub whats_new: WhatsNewSection,
    pub quick_actions: Vec<QuickActionMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionCounts {
    pub decisions: usize,
    pub workboard: usize,
    pub open_loops: usize,
    pub helper_questions: usize,
    pub printer_alerts: usize,
    /// Paused or failed unreviewed Agent Inbox tasks.
    #[serde(default)]
    pub agent_inbox: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemAction {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub risk: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,
    pub source: String,
    pub title: String,
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why_now: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_artifact: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub severity: String,
    pub target_view: String,
    pub target_id: Option<String>,
    /// The Print Lab name a printer alert's controls go to. `None` when Print
    /// Lab can't reach that printer, so the controls go through Chat.
    #[serde(default)]
    pub control_printer: Option<String>,
    pub created_at_ms: Option<u64>,
    pub actions: Vec<ItemAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedsAttentionSection {
    pub total: usize,
    pub counts: AttentionCounts,
    pub items: Vec<AttentionItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LivePrinter {
    pub name: String,
    pub link: String,
    pub lan: bool,
    pub k2_plus: bool,
    pub reachable: bool,
    pub active: bool,
    pub state: Option<String>,
    pub file: Option<String>,
    pub progress_pct: Option<f32>,
    pub eta_secs: Option<u64>,
    pub layer: Option<u32>,
    pub layers: Option<u32>,
    pub error: Option<String>,
    pub target_view: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveBgJob {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveBgRuns {
    pub live_count: usize,
    pub jobs: Vec<LiveBgJob>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRoutine {
    pub name: String,
    pub about: String,
    pub enabled: bool,
    pub triggers: Vec<String>,
    pub runs: u32,
    pub last_at_ms: Option<u64>,
    pub last_ok: Option<bool>,
    pub last_line: Option<String>,
    pub needs_consent: bool,
    pub has_fix: bool,
    pub target_view: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSection {
    pub active_count: usize,
    pub printers: Vec<LivePrinter>,
    pub bg_runs: LiveBgRuns,
    pub routines: Vec<LiveRoutine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNewItem {
    pub id: String,
    /// This occurrence of the item. Pulse reuses a card's id when the same
    /// source reports again, so "seen on Home" goes by this and not by `id`.
    #[serde(default)]
    pub seen_key: String,
    pub badge: String,
    pub source: String,
    pub title: String,
    pub summary: String,
    pub ago: Option<String>,
    pub target_view: String,
    pub target_id: Option<String>,
    pub risk: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulseSummaryItem {
    pub id: String,
    pub source: String,
    pub title: String,
    pub summary: String,
    pub ago: String,
    pub created_at: u64,
    pub link: String,
    pub area_label: String,
    pub loved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdeaSummaryItem {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub kind: String,
    pub action: String,
    pub skill: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateSummary {
    pub version: String,
    pub channel: String,
    pub updatable: bool,
    pub phase: String,
    pub target_version: Option<String>,
    pub download_pct: Option<u8>,
    pub note: Option<String>,
    pub check_failed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatesTileSummary {
    pub headline: String,
    pub caption: String,
    pub detail: Option<String>,
    pub tone: String,
    pub checked: bool,
    pub waiting_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDropItem {
    pub id: String,
    pub name: String,
    pub title: String,
    pub summary: String,
    pub created_at_ms: u64,
    pub target_view: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNewSection {
    pub items: Vec<WhatsNewItem>,
    pub pulse_posts: Vec<PulseSummaryItem>,
    pub ideas: Vec<IdeaSummaryItem>,
    pub app_update: AppUpdateSummary,
    pub updates_tile: UpdatesTileSummary,
    pub model_drops: Vec<ModelDropItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionMeta {
    pub id: String,
    pub label: String,
    pub description: String,
    pub target_view: String,
    pub target_id: Option<String>,
    pub action_kind: String,
    pub risk: String,
    pub badge_count: Option<usize>,
    pub enabled: bool,
}

/// Injectable runtime inputs so tests stay hermetic without global state or network I/O.
pub struct LiveInputs<'a> {
    pub decisions: Vec<Decision>,
    pub helper_ids: HashSet<String>,
    pub bg_jobs: Vec<LiveBgJob>,
    pub updates_sources: Option<UpdateSources>,
    pub update_phase: UpdatePhase,
    pub print_lab_enabled: bool,
    pub pulse_enabled: bool,
    pub telemetry_reader: &'a (dyn Fn(&str) -> Result<TelemetryView, String> + Sync),
}

pub fn snapshot_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SNAPSHOT_FILE)
}

/// Read the persisted Command Center snapshot, always marked `stale = true`.
/// Missing, oversized, malformed, or version-mismatched files return `None`.
pub fn read_snapshot(config_dir: &Path) -> Option<HomeCenterSnapshot> {
    let _held = SNAPSHOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = snapshot_path(config_dir);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > SNAPSHOT_CAP {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut snap: HomeCenterSnapshot = serde_json::from_str(trimmed).ok()?;
    if snap.version != SNAPSHOT_VERSION {
        return None;
    }
    snap.stale = true;
    Some(snap)
}

/// Persist the Command Center snapshot atomically.
pub fn write_snapshot(config_dir: &Path, snapshot: &HomeCenterSnapshot) -> Result<(), String> {
    let _held = SNAPSHOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(snapshot).map_err(|e| e.to_string())?;
    write_atomic(&snapshot_path(config_dir), &text)
}

fn ask_id(ui: &UiEvent) -> Option<&str> {
    match ui {
        UiEvent::Permission { id, .. } | UiEvent::Elicit { id, .. } => Some(id.as_str()),
        _ => None,
    }
}

fn collect_helper_ids(conversation_id: Option<&str>) -> HashSet<String> {
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut ids = HashSet::new();
    for (chat, ui) in helper_asks::all_waiting() {
        if let Some(id) = ask_id(&ui) {
            if seen_pairs.insert((chat, id.to_string())) {
                ids.insert(id.to_string());
            }
        }
    }
    if let Some(conv) = conversation_id.map(str::trim).filter(|s| !s.is_empty()) {
        for ui in helper_asks::waiting(conv) {
            if let Some(id) = ask_id(&ui) {
                if seen_pairs.insert((conv.to_string(), id.to_string())) {
                    ids.insert(id.to_string());
                }
            }
        }
    }
    ids
}

fn action(id: &str, label: &str, kind: &str, risk: &str) -> ItemAction {
    ItemAction {
        id: id.to_string(),
        label: label.to_string(),
        kind: kind.to_string(),
        risk: risk.to_string(),
    }
}

fn control_label(control: &str) -> String {
    match control {
        "pause" => "Pause print".to_string(),
        "cancel" => "Cancel print".to_string(),
        "resume" => "Resume print".to_string(),
        other => format!("Printer: {other}"),
    }
}

/// Only stopping a print asks first; pause and resume can be taken back.
fn control_risk(control: &str) -> &'static str {
    match control {
        "pause" | "resume" => "low",
        _ => "confirm",
    }
}

fn build_needs_attention(
    config_dir: &Path,
    decisions: Vec<Decision>,
    helper_ids: &HashSet<String>,
    raw_cards: &[UpdateCard],
    wb: Option<&WorkboardPage>,
    print_lab_enabled: bool,
    now_ms: u64,
) -> (NeedsAttentionSection, HashSet<String>) {
    let mut counts = AttentionCounts::default();
    let mut items = Vec::new();
    let mut print_alert_card_ids = HashSet::new();
    let mut active_dedup_keys: HashSet<String> = HashSet::new();

    for dec in decisions {
        let is_helper = helper_ids.contains(&dec.id);
        let source = if is_helper {
            counts.helper_questions += 1;
            "helper_question"
        } else {
            counts.decisions += 1;
            "decision_inbox"
        };
        let actions = if dec.kind == "permission" {
            if dec.hard {
                vec![action("open_chat", "Open in chat", "openChat", "low")]
            } else {
                vec![
                    action("allow", "Allow", "approve", "confirm"),
                    action("deny", "Deny", "deny", "low"),
                    action("open_chat", "Open chat", "openChat", "low"),
                ]
            }
        } else {
            vec![
                action("open_chat", "Answer in chat", "openChat", "low"),
                action("dismiss", "Cancel ask", "cancel", "low"),
            ]
        };
        active_dedup_keys.insert(text_quality::dedup_key(&dec.what));
        items.push(AttentionItem {
            id: format!("{source}:{}", dec.id),
            source: source.to_string(),
            title: dec.what,
            detail: Some(if dec.kind == "permission" {
                if dec.hard {
                    "Requires review in chat".to_string()
                } else {
                    "Approval waiting".to_string()
                }
            } else {
                "Question waiting".to_string()
            }),
            why_now: None,
            target_artifact: None,
            pinned: false,
            severity: if dec.hard { "high" } else { "normal" }.to_string(),
            target_view: "chat".to_string(),
            target_id: Some(dec.chat_id),
            control_printer: None,
            created_at_ms: None,
            actions,
        });
    }

    let fleet = if print_lab_enabled {
        Fleet::load(config_dir).ok()
    } else {
        None
    };
    for card in raw_cards {
        if card.status == UpdateStatus::Dismissed || card.pulse.snoozed_until > now_ms {
            continue;
        }
        if !print_alerts::is_print_alert_card(card) && card.pulse.print_alert.is_none() {
            continue;
        }
        print_alert_card_ids.insert(card.id.clone());
        counts.printer_alerts += 1;
        let meta = card.pulse.print_alert.as_ref();
        let alert_kind = meta.map(|m| m.alert.as_str()).unwrap_or("");
        let title_lower = card.title.to_ascii_lowercase();
        let severity = if matches!(alert_kind, "failed" | "filament")
            || title_lower.contains("failed")
            || title_lower.contains("filament")
        {
            "high"
        } else {
            "normal"
        };
        let mut actions = vec![
            action("open_print_lab", "Open Print Lab", "nav", "low"),
            action("dismiss", "Dismiss", "dismiss", "low"),
        ];
        if let Some(m) = meta {
            for ctrl in &m.controls {
                actions.push(action(
                    &format!("printer_{ctrl}"),
                    &control_label(ctrl),
                    "printerControl",
                    control_risk(ctrl),
                ));
            }
        }
        active_dedup_keys.insert(text_quality::dedup_key(&card.title));
        items.push(AttentionItem {
            id: format!("printer_alert:{}", card.id),
            source: "printer_alert".to_string(),
            title: card.title.clone(),
            detail: meta
                .and_then(|m| m.progress.clone())
                .or_else(|| card.body.clone()),
            why_now: None,
            target_artifact: None,
            pinned: false,
            severity: severity.to_string(),
            target_view: "print-lab".to_string(),
            target_id: Some(
                meta.map(|m| m.printer_key.clone())
                    .unwrap_or_else(|| card.id.clone()),
            ),
            control_printer: meta
                .zip(fleet.as_ref())
                .and_then(|(m, f)| f.alert_printer(config_dir, &m.printer_key)),
            created_at_ms: Some(card.created_at),
            actions,
        });
    }

    if let Some(page) = wb {
        for col in &page.columns {
            if col.lane == Lane::Done {
                continue;
            }
            for card in &col.cards {
                active_dedup_keys.insert(text_quality::dedup_key(&card.title));
                let waits = col.lane == Lane::Blocked
                    || (col.lane == Lane::FollowUp && card.fresh)
                    || card.can_resume;
                if !waits {
                    continue;
                }
                counts.workboard += 1;
                let why = match col.lane {
                    Lane::Blocked => "Blocked",
                    Lane::FollowUp => "New report",
                    _ => "Paused",
                };
                let severity = if col.lane == Lane::Blocked {
                    "high"
                } else {
                    "normal"
                };
                let (target_view, target_id) = match &card.chat {
                    Some(chat_id) => ("chat", Some(chat_id.clone())),
                    None => ("workboard", Some(card.id.clone())),
                };
                let mut actions = vec![action("review", "Review", "open", "low")];
                if card.can_resume {
                    actions.push(action("resume", "Resume run", "resume", "low"));
                }
                items.push(AttentionItem {
                    id: format!("workboard:{}", card.id),
                    source: "workboard".to_string(),
                    title: card.title.clone(),
                    detail: Some(why.to_string()),
                    why_now: None,
                    target_artifact: None,
                    pinned: false,
                    severity: severity.to_string(),
                    target_view: target_view.to_string(),
                    target_id,
                    control_printer: None,
                    created_at_ms: Some(card.updated_ms),
                    actions,
                });
            }
        }
    }

    for run in bg_runs::durable::home_attention_runs(config_dir) {
        counts.agent_inbox += 1;
        let paused = run.status == nyx_core::bg_runs::Status::Paused;
        let title = run.title.clone();
        active_dedup_keys.insert(text_quality::dedup_key(&title));
        let mut actions = Vec::new();
        if paused {
            actions.push(action("resume", "Resume", "resume", "low"));
        }
        if run.conversation_id.is_some() && !run.chat_deleted {
            actions.push(action("open_chat", "Open chat", "openChat", "low"));
        }
        actions.push(action("dismiss", "Dismiss", "dismiss", "low"));
        items.push(AttentionItem {
            id: format!("agent_inbox:{}", run.id),
            source: "agent_inbox".to_string(),
            title,
            detail: Some(if paused {
                "Paused".to_string()
            } else {
                "Failed".to_string()
            }),
            why_now: None,
            target_artifact: None,
            pinned: false,
            severity: if paused { "high" } else { "normal" }.to_string(),
            // Agent Inbox lives above Chat; open the originating chat when known.
            target_view: "chat".to_string(),
            target_id: run.conversation_id.clone(),
            control_printer: None,
            created_at_ms: Some(run.updated_at),
            actions,
        });
    }

    let store = anticipation::load(config_dir);
    let dedup = nyx_core::surface_dedup::SurfaceDedupLedger::load(
        &config_dir.join(nyx_core::surface_dedup::FILE_NAME),
    );
    let mut visible_loops: Vec<&anticipation::OpenLoop> = store
        .loops
        .iter()
        .filter(|open_loop| {
            anticipation::is_loop_visible(&store, open_loop, now_ms)
                && !dedup.is_dismissed(open_loop.display_text(), now_ms)
        })
        .collect();
    visible_loops.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.opened_ms.cmp(&a.opened_ms)));
    for open_loop in visible_loops {
        let title = open_loop.display_text().to_string();
        let dk = text_quality::dedup_key(&title);
        if !active_dedup_keys.insert(dk) {
            continue;
        }
        counts.open_loops += 1;
        items.push(AttentionItem {
            id: format!("open_loop:{}", open_loop.key),
            source: "open_loop".to_string(),
            title,
            detail: Some("Open loop".to_string()),
            why_now: open_loop.why_now.clone(),
            target_artifact: open_loop.target_artifact.clone(),
            pinned: open_loop.pinned,
            severity: "normal".to_string(),
            target_view: "chat".to_string(),
            target_id: Some(open_loop.key.clone()),
            control_printer: None,
            created_at_ms: Some(open_loop.opened_ms),
            actions: vec![
                action("continue", "Continue", "open", "low"),
                action(
                    "pin",
                    if open_loop.pinned { "Pinned" } else { "Pin" },
                    "pin",
                    "low",
                ),
                action("snooze", "Snooze", "snooze", "low"),
                action("dismiss", "Dismiss", "dismiss", "low"),
            ],
        });
    }

    let section = NeedsAttentionSection {
        total: items.len(),
        counts,
        items,
    };
    (section, print_alert_card_ids)
}

fn live_printer_from(card: FleetCard, telem: Option<Result<TelemetryView, String>>) -> LivePrinter {
    match telem {
        Some(Ok(t)) => {
            let active = matches!(t.state.as_deref(), Some("printing" | "paused"));
            LivePrinter {
                name: card.name,
                link: card.link,
                lan: card.lan,
                k2_plus: card.k2_plus || t.k2_plus,
                reachable: t.reachable,
                active,
                state: t.state,
                file: t.file,
                progress_pct: t.progress_pct,
                eta_secs: t.eta_secs,
                layer: t.layer,
                layers: t.layers,
                error: t.error,
                target_view: "print-lab".to_string(),
            }
        }
        Some(Err(err)) => LivePrinter {
            name: card.name,
            link: card.link,
            lan: card.lan,
            k2_plus: card.k2_plus,
            reachable: false,
            active: false,
            state: None,
            file: None,
            progress_pct: None,
            eta_secs: None,
            layer: None,
            layers: None,
            error: Some(err),
            target_view: "print-lab".to_string(),
        },
        None => LivePrinter {
            name: card.name,
            link: card.link,
            lan: card.lan,
            k2_plus: card.k2_plus,
            reachable: false,
            active: false,
            state: None,
            file: None,
            progress_pct: None,
            eta_secs: None,
            layer: None,
            layers: None,
            error: if card.lan {
                None
            } else {
                Some("USB telemetry needs an explicit connection in Chat.".to_string())
            },
            target_view: "print-lab".to_string(),
        },
    }
}

fn collect_printers(
    config_dir: &Path,
    print_lab_enabled: bool,
    telemetry_reader: &(dyn Fn(&str) -> Result<TelemetryView, String> + Sync),
) -> Vec<LivePrinter> {
    let fleet = print_lab::fleet_view(config_dir).unwrap_or(FleetView {
        printers: Vec::new(),
    });
    if !print_lab_enabled {
        return fleet
            .printers
            .into_iter()
            .map(|c| live_printer_from(c, None))
            .collect();
    }

    let mut lan_indices = Vec::new();
    for (idx, card) in fleet.printers.iter().enumerate() {
        if card.lan && lan_indices.len() < MAX_LAN_PRINTER_PROBES {
            lan_indices.push(idx);
        }
    }

    let probed: Vec<(usize, Result<TelemetryView, String>)> = std::thread::scope(|s| {
        let handles: Vec<_> = lan_indices
            .iter()
            .map(|&idx| {
                let name = fleet.printers[idx].name.as_str();
                (idx, s.spawn(move || telemetry_reader(name)))
            })
            .collect();
        handles
            .into_iter()
            .map(|(idx, h)| {
                let res = h
                    .join()
                    .unwrap_or_else(|_| Err("Printer status check failed.".to_string()));
                (idx, res)
            })
            .collect()
    });

    fleet
        .printers
        .into_iter()
        .enumerate()
        .map(|(idx, card)| {
            let telem = probed
                .iter()
                .find(|(i, _)| *i == idx)
                .map(|(_, res)| res.clone());
            live_printer_from(card, telem)
        })
        .collect()
}

fn collect_routines(config_dir: &Path) -> Vec<LiveRoutine> {
    #[cfg(desktop)]
    {
        crate::routines_page::local_rows(config_dir)
            .into_iter()
            .map(|r| LiveRoutine {
                name: r.name,
                about: r.about,
                enabled: r.on,
                triggers: r.triggers,
                runs: r.runs,
                last_at_ms: r.last_at_ms,
                last_ok: r.last_ok,
                last_line: r.last_line,
                needs_consent: matches!(
                    r.consent,
                    Some(
                        crate::routines_page::Consent::NotAllowed
                            | crate::routines_page::Consent::Edited
                    )
                ),
                has_fix: r.fix.is_some(),
                target_view: "automations".to_string(),
            })
            .collect()
    }
    #[cfg(not(desktop))]
    {
        let _ = config_dir;
        Vec::new()
    }
}

fn collect_live_section(
    config_dir: &Path,
    wb: Option<&WorkboardPage>,
    bg_jobs: Vec<LiveBgJob>,
    print_lab_enabled: bool,
    telemetry_reader: &(dyn Fn(&str) -> Result<TelemetryView, String> + Sync),
) -> LiveSection {
    let printers = collect_printers(config_dir, print_lab_enabled, telemetry_reader);
    let routines = collect_routines(config_dir);
    let running_workboard = wb.map_or(0, |page| {
        page.columns
            .iter()
            .filter(|c| c.lane != Lane::Done)
            .flat_map(|c| c.cards.iter())
            .filter(|card| card.running)
            .count()
    });
    let active_printers = printers.iter().filter(|p| p.active).count();
    let bg_live_count = bg_jobs.len();
    LiveSection {
        active_count: active_printers + bg_live_count + running_workboard,
        printers,
        bg_runs: LiveBgRuns {
            live_count: bg_live_count,
            jobs: bg_jobs,
        },
        routines,
    }
}

fn tone_label(tone: Tone) -> &'static str {
    match tone {
        Tone::Normal => "normal",
        Tone::Warn => "warn",
        Tone::Alert => "alert",
        Tone::Quiet => "quiet",
    }
}

fn count_updates_waiting(s: &UpdateSources) -> usize {
    usize::from(s.loadout_newer.is_some())
        + s.steam.as_ref().map_or(0, Vec::len)
        + [&s.system, &s.apps, &s.windows]
            .iter()
            .map(|f| f.as_ref().map_or(0, Found::count))
            .sum::<usize>()
        + match &s.drivers {
            Some(Drivers::Ready { items, .. } | Drivers::Windows { items }) => items.len(),
            _ => 0,
        }
}

fn app_update_summary(view: UpdateView, phase: UpdatePhase) -> AppUpdateSummary {
    let (phase_name, target_version, download_pct, note) = match phase {
        UpdatePhase::Idle => ("idle", view.available, None, view.note),
        UpdatePhase::Downloading { version, pct } => ("downloading", Some(version), pct, view.note),
        UpdatePhase::Ready { version, note } => {
            ("ready", Some(version), Some(100), note.or(view.note))
        }
        UpdatePhase::Failed { version, note } => ("failed", version, None, Some(note)),
    };
    AppUpdateSummary {
        version: view.version,
        channel: view.channel.to_string(),
        updatable: view.updatable,
        phase: phase_name.to_string(),
        target_version,
        download_pct,
        note,
        check_failed: view.check_failed,
    }
}

fn collect_model_drops(raw_cards: &[UpdateCard], now_ms: u64) -> Vec<ModelDropItem> {
    let mut drops = Vec::new();
    for card in raw_cards {
        if card.status == UpdateStatus::Dismissed || card.pulse.snoozed_until > now_ms {
            continue;
        }
        let Some(name) = card.source_id.strip_prefix("model-drop:") else {
            continue;
        };
        if !model_drop::is_model(name) {
            continue;
        }
        drops.push(ModelDropItem {
            id: card.id.clone(),
            name: name.to_string(),
            title: card.title.clone(),
            summary: card.body.clone().unwrap_or_default(),
            created_at_ms: card.created_at,
            target_view: "print-lab".to_string(),
        });
    }
    drops.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    drops
}

fn collect_whats_new(
    config_dir: &Path,
    raw_cards: &[UpdateCard],
    print_alert_card_ids: &HashSet<String>,
    updates_sources: Option<&UpdateSources>,
    update_phase: UpdatePhase,
    pulse_enabled: bool,
    now_ms: u64,
) -> WhatsNewSection {
    let update_view = UpdateView::now(config_dir);
    let app_update = app_update_summary(update_view, update_phase);
    let tile = home_tiles::updates_view(&app_update.version, updates_sources);
    let waiting_count = updates_sources.map_or(0, count_updates_waiting);
    let updates_tile = UpdatesTileSummary {
        headline: tile.text.big,
        caption: tile.text.caption,
        detail: tile.text.detail,
        tone: tone_label(tile.text.tone).to_string(),
        checked: updates_sources.is_some(),
        waiting_count,
    };

    let model_drops = collect_model_drops(raw_cards, now_ms);
    let model_drop_ids: HashSet<&str> = model_drops.iter().map(|d| d.id.as_str()).collect();

    let (pulse_posts, ideas) = if pulse_enabled {
        match pulse::peek(config_dir, now_ms) {
            Ok(page) => {
                let posts = page
                    .feed
                    .into_iter()
                    .filter(|p| {
                        !print_alert_card_ids.contains(&p.id)
                            && !model_drop_ids.contains(p.id.as_str())
                    })
                    .map(|p| PulseSummaryItem {
                        id: p.id,
                        source: p.source,
                        title: p.title,
                        summary: p.summary,
                        ago: p.ago,
                        created_at: p.created_at,
                        link: p.link,
                        area_label: p.area_label,
                        loved: p.loved,
                    })
                    .collect();
                let ideas = page
                    .ideas
                    .into_iter()
                    .flat_map(|g| g.ideas)
                    .map(|i| IdeaSummaryItem {
                        id: i.id,
                        title: i.title,
                        summary: i.summary,
                        kind: i.kind,
                        action: i.action,
                        skill: i.skill,
                    })
                    .collect();
                (posts, ideas)
            }
            Err(_) => (Vec::new(), Vec::new()),
        }
    } else {
        (Vec::new(), Vec::new())
    };

    let created: HashMap<&str, u64> = raw_cards
        .iter()
        .map(|c| (c.id.as_str(), c.created_at))
        .collect();
    let occurrence = |id: &str| format!("{id}@{}", created.get(id).copied().unwrap_or_default());

    let mut items: Vec<WhatsNewItem> = Vec::new();
    if matches!(app_update.phase.as_str(), "ready" | "downloading")
        || updates_tile.waiting_count > 0
    {
        let (title, summary) = match app_update.phase.as_str() {
            "ready" => (
                format!(
                    "Update ready{}",
                    app_update
                        .target_version
                        .as_deref()
                        .map(|v| format!(": {v}"))
                        .unwrap_or_default()
                ),
                app_update
                    .note
                    .clone()
                    .unwrap_or_else(|| "Restart when you are ready to install it.".to_string()),
            ),
            "downloading" => (
                format!(
                    "Downloading update{}",
                    app_update
                        .target_version
                        .as_deref()
                        .map(|v| format!(": {v}"))
                        .unwrap_or_default()
                ),
                app_update
                    .download_pct
                    .map(|p| format!("{p}% complete"))
                    .unwrap_or_else(|| "Download in progress.".to_string()),
            ),
            _ => (updates_tile.headline.clone(), updates_tile.caption.clone()),
        };
        items.push(WhatsNewItem {
            id: "updates:pending".to_string(),
            seen_key: format!(
                "updates:pending@{}",
                app_update
                    .target_version
                    .as_deref()
                    .unwrap_or(&updates_tile.headline)
            ),
            badge: "updated".to_string(),
            source: if app_update.phase == "idle" {
                "updates_tile"
            } else {
                "app_update"
            }
            .to_string(),
            title,
            summary,
            ago: None,
            target_view: "updates".to_string(),
            target_id: None,
            risk: "low".to_string(),
        });
    }

    for drop in &model_drops {
        items.push(WhatsNewItem {
            id: format!("model_drop:{}", drop.id),
            seen_key: format!("model_drop:{}", occurrence(&drop.id)),
            badge: "new".to_string(),
            source: "model_drop".to_string(),
            title: drop.title.clone(),
            summary: drop.summary.clone(),
            ago: None,
            target_view: drop.target_view.clone(),
            target_id: Some(drop.name.clone()),
            risk: "low".to_string(),
        });
    }

    for post in &pulse_posts {
        items.push(WhatsNewItem {
            id: format!("pulse:{}", post.id),
            seen_key: format!("pulse:{}", occurrence(&post.id)),
            badge: "new".to_string(),
            source: "pulse".to_string(),
            title: post.title.clone(),
            summary: post.summary.clone(),
            ago: (!post.ago.is_empty()).then(|| post.ago.clone()),
            target_view: "pulse".to_string(),
            target_id: Some(post.id.clone()),
            risk: "low".to_string(),
        });
    }

    for idea in &ideas {
        items.push(WhatsNewItem {
            id: format!("idea:{}", idea.id),
            seen_key: format!("idea:{}", occurrence(&idea.id)),
            badge: "idea".to_string(),
            source: "idea".to_string(),
            title: idea.title.clone(),
            summary: idea.summary.clone(),
            ago: None,
            target_view: "pulse".to_string(),
            target_id: Some(idea.id.clone()),
            risk: "low".to_string(),
        });
    }

    WhatsNewSection {
        items,
        pulse_posts,
        ideas,
        app_update,
        updates_tile,
        model_drops,
    }
}

fn build_quick_actions(
    needs_attention: &NeedsAttentionSection,
    live: &LiveSection,
    whats_new: &WhatsNewSection,
    caps: capabilities::Capabilities,
) -> Vec<QuickActionMeta> {
    let updates_badge = if whats_new.updates_tile.waiting_count > 0 {
        Some(whats_new.updates_tile.waiting_count)
    } else if matches!(whats_new.app_update.phase.as_str(), "ready" | "downloading") {
        Some(1)
    } else {
        None
    };
    let active_printers = live.printers.iter().filter(|p| p.active).count();
    let new_badge = whats_new.items.len().min(VISIBLE_DIGEST_ITEMS);

    vec![
        QuickActionMeta {
            id: "new_chat".to_string(),
            label: "New chat".to_string(),
            description: "Start a fresh conversation.".to_string(),
            target_view: "chat".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: None,
            enabled: true,
        },
        QuickActionMeta {
            id: "review_attention".to_string(),
            label: "Needs attention".to_string(),
            description: "Review waiting decisions, alerts, and open loops.".to_string(),
            target_view: "workboard".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: (needs_attention.total > 0).then_some(needs_attention.total),
            enabled: true,
        },
        QuickActionMeta {
            id: "open_print_lab".to_string(),
            label: "Print Lab".to_string(),
            description: "Check live printer status and models.".to_string(),
            target_view: "print-lab".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: (active_printers > 0).then_some(active_printers),
            enabled: caps.print_lab,
        },
        QuickActionMeta {
            id: "open_pulse".to_string(),
            label: "Pulse".to_string(),
            description: "Open updates, news, and ideas.".to_string(),
            target_view: "pulse".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: (new_badge > 0).then_some(new_badge),
            enabled: caps.pulse,
        },
        QuickActionMeta {
            id: "open_updates".to_string(),
            label: "Updates".to_string(),
            description: "Check app, system, and driver updates.".to_string(),
            target_view: "updates".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: updates_badge,
            enabled: true,
        },
        QuickActionMeta {
            id: "open_automations".to_string(),
            label: "Automations".to_string(),
            description: "View routines and scheduled jobs.".to_string(),
            target_view: "automations".to_string(),
            target_id: None,
            action_kind: "nav".to_string(),
            risk: "low".to_string(),
            badge_count: (!live.routines.is_empty()).then_some(live.routines.len()),
            enabled: true,
        },
    ]
}

fn current_bg_jobs() -> Vec<LiveBgJob> {
    let mut jobs: Vec<LiveBgJob> = bg_runs::active_runs()
        .into_iter()
        .map(|(id, title)| LiveBgJob {
            id: format!("bg:{id}"),
            title,
            kind: "bg".to_string(),
            status: "running".to_string(),
        })
        .collect();
    jobs.extend(
        run_resume::active_runs()
            .into_iter()
            .map(|(id, title)| LiveBgJob {
                id: format!("resumed:{id}"),
                title,
                kind: "resumed".to_string(),
                status: "running".to_string(),
            }),
    );
    jobs
}

fn current_update_phase() -> UpdatePhase {
    #[cfg(desktop)]
    {
        shell_update::plugin::phase()
    }
    #[cfg(not(desktop))]
    {
        UpdatePhase::Idle
    }
}

/// Build the aggregate payload using injected inputs and persist `home_snapshot.json`.
pub fn collect_with(config_dir: &Path, now_ms: u64, inputs: LiveInputs<'_>) -> HomeCenterSnapshot {
    let raw_cards = pulse::cards(config_dir).unwrap_or_default();
    let wb = workboard::load(config_dir).ok();
    let (needs_attention, print_alert_card_ids) = build_needs_attention(
        config_dir,
        inputs.decisions,
        &inputs.helper_ids,
        &raw_cards,
        wb.as_ref(),
        inputs.print_lab_enabled,
        now_ms,
    );
    let live = collect_live_section(
        config_dir,
        wb.as_ref(),
        inputs.bg_jobs,
        inputs.print_lab_enabled,
        inputs.telemetry_reader,
    );
    let whats_new = collect_whats_new(
        config_dir,
        &raw_cards,
        &print_alert_card_ids,
        inputs.updates_sources.as_ref(),
        inputs.update_phase,
        inputs.pulse_enabled,
        now_ms,
    );
    let mut caps = capabilities::current();
    caps.print_lab = inputs.print_lab_enabled;
    caps.pulse = inputs.pulse_enabled;
    let quick_actions = build_quick_actions(&needs_attention, &live, &whats_new, caps);
    let snapshot = HomeCenterSnapshot {
        version: SNAPSHOT_VERSION,
        updated_at_ms: now_ms,
        stale: false,
        payload: HomeCenterPayload {
            needs_attention,
            live,
            whats_new,
            quick_actions,
        },
    };
    let _ = write_snapshot(config_dir, &snapshot);
    snapshot
}

/// Read live Command Center state from all local sources and persist a fresh snapshot.
pub fn collect_live(
    config_dir: &Path,
    conversation_id: Option<&str>,
    now_ms: u64,
) -> HomeCenterSnapshot {
    let caps = capabilities::current();
    let dir = config_dir.to_path_buf();
    let reader = move |name: &str| print_lab::telemetry_view(&dir, name);
    let inputs = LiveInputs {
        decisions: inbox::decisions(config_dir),
        helper_ids: collect_helper_ids(conversation_id),
        bg_jobs: current_bg_jobs(),
        updates_sources: home_updates::last(),
        update_phase: current_update_phase(),
        print_lab_enabled: caps.print_lab,
        pulse_enabled: caps.pulse,
        telemetry_reader: &reader,
    };
    collect_with(config_dir, now_ms, inputs)
}

/// Read the last saved Home Command Center snapshot without probing live sources.
#[tauri::command]
pub(crate) async fn get_home_center_snapshot(
    state: State<'_, ShellState>,
) -> Result<Option<HomeCenterSnapshot>, String> {
    let dir = state.config_dir.clone();
    off_main(move || read_snapshot(&dir)).await
}

/// Collect the live Home Command Center aggregate and persist it as the instant snapshot.
#[tauri::command]
pub(crate) async fn get_home_center(
    state: State<'_, ShellState>,
    conversation_id: Option<String>,
) -> Result<HomeCenterSnapshot, String> {
    let dir = state.config_dir.clone();
    off_main(move || collect_live(&dir, conversation_id.as_deref(), nyx_core::now_ms())).await
}

/// Dismiss an open loop by key, stamping `closed_ms` and recording its dismissal key.
pub fn dismiss_open_loop(config_dir: &Path, key: &str, now_ms: u64) -> Result<(), String> {
    let clean = anticipation::normalize_loop_key(key);
    if clean.is_empty() {
        return Err("Open loop key is required.".to_string());
    }
    let chip_id = format!("anticipate:loop:{clean}");
    let mut dismissed_text: Option<String> = None;
    anticipation::update_store(config_dir, |store| {
        dismissed_text = store
            .loops
            .iter()
            .find(|l| anticipation::normalize_loop_key(&l.key) == clean)
            .map(|l| l.display_text().to_string());
        anticipation::dismiss_at(store, &chip_id, now_ms);
        Ok(())
    })?;
    let primary = dismissed_text.as_deref().unwrap_or(&clean);
    crate::pulse_digests::record_surface_dismissed(config_dir, primary, Some(&clean), now_ms);
    Ok(())
}

/// Dismiss an open loop surfaced in the Home Command Center Needs Attention zone.
#[tauri::command]
pub(crate) async fn dismiss_home_open_loop(
    state: State<'_, ShellState>,
    key: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || dismiss_open_loop(&dir, &key, nyx_core::now_ms())).await?
}

/// Pin or unpin an open loop. Pinning starts the 14-day window once; unpinning
/// returns an unaccepted, non-time-bound loop to its original 72-hour window.
pub fn pin_open_loop(
    config_dir: &Path,
    key: &str,
    pinned: bool,
    now_ms: u64,
) -> Result<bool, String> {
    let clean = anticipation::normalize_loop_key(key);
    if clean.is_empty() {
        return Err("Open loop key is required.".to_string());
    }
    anticipation::update_store(config_dir, |store| {
        if !anticipation::pin_loop(store, &clean, pinned, now_ms) {
            return Err("Open loop not found.".to_string());
        }
        Ok(pinned)
    })
}

/// Pin or unpin an open loop surfaced in Home Needs Attention.
#[tauri::command]
pub(crate) async fn pin_home_open_loop(
    state: State<'_, ShellState>,
    key: String,
    pinned: bool,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || pin_open_loop(&dir, &key, pinned, nyx_core::now_ms())).await?
}

/// Snooze an open loop across all surfaces until `until_ms` (default 24 hours)
/// or genuinely new activity. Does not count as dismissal.
pub fn snooze_open_loop(
    config_dir: &Path,
    key: &str,
    until_ms: Option<u64>,
    now_ms: u64,
) -> Result<u64, String> {
    let clean = anticipation::normalize_loop_key(key);
    if clean.is_empty() {
        return Err("Open loop key is required.".to_string());
    }
    let until = until_ms.unwrap_or_else(|| now_ms.saturating_add(anticipation::DEFAULT_SNOOZE_MS));
    anticipation::update_store(config_dir, |store| {
        if !anticipation::snooze_loop(store, &clean, until, now_ms) {
            return Err("Open loop not found.".to_string());
        }
        Ok(until)
    })
}

/// Snooze an open loop surfaced in Home Needs Attention.
#[tauri::command]
pub(crate) async fn snooze_home_open_loop(
    state: State<'_, ShellState>,
    key: String,
    until_ms: Option<u64>,
) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || snooze_open_loop(&dir, &key, until_ms, nyx_core::now_ms())).await?
}

/// Mark an open loop accepted (user clicked Continue or set a reminder).
/// Starts the 14-day window once; repeated calls do not extend it.
pub fn accept_open_loop(config_dir: &Path, key: &str, now_ms: u64) -> Result<bool, String> {
    let clean = anticipation::normalize_loop_key(key);
    if clean.is_empty() {
        return Err("Open loop key is required.".to_string());
    }
    anticipation::update_store(config_dir, |store| {
        Ok(anticipation::accept_loop(store, &clean, now_ms))
    })
}

/// Mark an open loop accepted from Home Needs Attention.
#[tauri::command]
pub(crate) async fn accept_home_open_loop(
    state: State<'_, ShellState>,
    key: String,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || accept_open_loop(&dir, &key, nyx_core::now_ms())).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::anticipation::{LoopStatus, OpenLoop, OpenLoopsStore};
    use nyx_core::creality::{FleetPrinter, Link, Ports};
    use nyx_core::home::updates::UpdateItem;
    use nyx_core::model_drop::{ModelFile, ModelOffer};
    use nyx_core::print_alerts::{AlertKind, AlertResult, PrintState, PrinterKind, PrinterStatus};
    use nyx_core::update_feed::{digest_card, idea_card};
    use nyx_core::work_run::board_path;
    use nyx_core::{BoardCard, BoardStatus};
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp_dir(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-home-center-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_board(config_dir: &Path, cards: Vec<BoardCard>) {
        let path = board_path(config_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_string_pretty(&cards).unwrap()).unwrap();
    }

    #[test]
    fn aggregate_covers_all_four_sections_across_all_sources() {
        let dir = tmp_dir("aggregate");
        let now = 1_750_000_000_000u64;

        // Workboard: Blocked + fresh FollowUp + Done (Done must be excluded).
        let mut blocked = BoardCard::new("Fix K2 extrusion", "Check nozzle", "");
        blocked.status = BoardStatus::Blocked;
        blocked.updated_ms = now - 1000;

        let mut follow_up = BoardCard::new("Morning report ready", "Summary", "");
        follow_up.status = BoardStatus::FollowUp;
        follow_up.fresh = true;
        follow_up.updated_ms = now - 2000;

        let mut done = BoardCard::new("Old finished card", "", "");
        done.status = BoardStatus::Done;
        write_board(&dir, vec![blocked, follow_up, done]);
        let wb = workboard::load(&dir).unwrap();
        let tile_view = home_tiles::decisions_view(&wb);
        assert_eq!(tile_view.text.big, "2");

        // Open loops: 1 active, 1 expired, 1 dismissed, 1 closed.
        let store = OpenLoopsStore {
            loops: vec![
                OpenLoop {
                    key: "bench-cal".into(),
                    summary: "Verify pressure advance".into(),
                    status: LoopStatus::Open,
                    opened_ms: now - 5000,
                    closed_ms: None,
                    expires_ms: now + 60_000,
                    ..Default::default()
                },
                OpenLoop {
                    key: "expired-loop".into(),
                    summary: "Expired".into(),
                    status: LoopStatus::Open,
                    opened_ms: now - 90_000,
                    closed_ms: None,
                    expires_ms: now - 1,
                    ..Default::default()
                },
                OpenLoop {
                    key: "dismissed-loop".into(),
                    summary: "Dismissed".into(),
                    status: LoopStatus::Open,
                    opened_ms: now - 5000,
                    closed_ms: None,
                    expires_ms: now + 60_000,
                    ..Default::default()
                },
                OpenLoop {
                    key: "closed-loop".into(),
                    summary: "Closed".into(),
                    status: LoopStatus::Closed,
                    opened_ms: now - 5000,
                    closed_ms: Some(now - 1000),
                    expires_ms: now + 60_000,
                    ..Default::default()
                },
            ],
            dismissed: vec!["loop:dismissed-loop".into()],
            ..OpenLoopsStore::default()
        };
        anticipation::save(&dir, &store).unwrap();

        // Pulse cards: 1 printer alert, 1 model drop, 1 regular feed post, 1 idea.
        let alert = print_alerts::alert_card(
            &AlertResult {
                kind: AlertKind::Failed,
                printer_key: "k2-plus".into(),
                status: PrinterStatus {
                    name: "K2 Plus".into(),
                    kind: PrinterKind::Moonraker,
                    state: PrintState::Error,
                    progress_pct: Some(55.0),
                    eta_secs: None,
                    filename: Some("gear.gcode".into()),
                    message: Some("Extruder fault".into()),
                    camera_path: None,
                    cancelled: false,
                },
                camera_enabled: false,
            },
            now - 500,
        );
        let drop_card = ModelOffer {
            file: ModelFile {
                path: dir.join("bracket.3mf"),
                name: "bracket.3mf".into(),
                bytes: 2048,
            },
            dims: Some([40.0, 30.0, 12.0]),
            thumb: None,
        }
        .card(None, now - 400);
        let post = digest_card(
            "feed:news-1",
            "Release notes published",
            "New improvements landed.",
            now - 300,
        );
        let idea = idea_card(
            "idea:clean-1",
            "I can tidy Downloads",
            "Archive old installers",
            now - 200,
        );
        let cards = vec![alert, drop_card, post, idea];
        std::fs::write(
            dir.join("updates.json"),
            serde_json::to_string_pretty(&cards).unwrap(),
        )
        .unwrap();

        // Fleet: 1 LAN K2 Plus printer.
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "K2 Plus".into(),
            link: Link::Lan {
                ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
                ports: Ports::default(),
            },
            key: None,
        });
        fleet.save(&dir).unwrap();

        // Decisions: 1 regular inbox permission + 1 helper question.
        let mut helper_ids = HashSet::new();
        helper_ids.insert("h1".to_string());
        let decisions = vec![
            Decision {
                id: "d1".into(),
                kind: "permission".into(),
                chat_id: "chat-1".into(),
                what: "Run build".into(),
                full_what: "Run build".into(),
                hard: false,
            },
            Decision {
                id: "h1".into(),
                kind: "elicit".into(),
                chat_id: "chat-2".into(),
                what: "Pick target branch".into(),
                full_what: "Pick target branch".into(),
                hard: false,
            },
        ];

        let fake_telemetry = |name: &str| {
            Ok(TelemetryView {
                name: name.to_string(),
                reachable: true,
                error: None,
                model: Some("K2 Plus".into()),
                bucket: Some("moonraker".into()),
                state: Some("printing".into()),
                file: Some("gear.gcode".into()),
                progress_pct: Some(42.0),
                eta_secs: Some(900),
                layer: Some(42),
                layers: Some(100),
                nozzle: None,
                bed: None,
                chamber: None,
                thumbnail: None,
                slots: Vec::new(),
                k2_plus: true,
                calibration_default: true,
                message: None,
                exclude_object: None,
                light: None,
                fans: None,
                speed_pct: None,
                flow_pct: None,
                capabilities: None,
                box_status: None,
                boxes: Vec::new(),
                sampled_at_ms: Some(now),
            })
        };

        let updates_sources = UpdateSources {
            version: "3.16.0".into(),
            loadout_newer: Some("3.17.0".into()),
            loadout_updatable: true,
            steam: Some(vec!["Portal 2".into()]),
            system: Some(Found::items(vec![UpdateItem::named("mesa")])),
            ..UpdateSources::default()
        };

        let snap = collect_with(
            &dir,
            now,
            LiveInputs {
                decisions,
                helper_ids,
                bg_jobs: vec![LiveBgJob {
                    id: "bg:1".into(),
                    title: "Index docs".into(),
                    kind: "bg".into(),
                    status: "running".into(),
                }],
                updates_sources: Some(updates_sources),
                update_phase: UpdatePhase::Ready {
                    version: "3.17.0".into(),
                    note: None,
                },
                print_lab_enabled: true,
                pulse_enabled: true,
                telemetry_reader: &fake_telemetry,
            },
        );

        assert!(!snap.stale);
        assert_eq!(snap.version, SNAPSHOT_VERSION);
        assert_eq!(snap.updated_at_ms, now);

        // Needs Attention checks.
        let att = &snap.payload.needs_attention;
        assert_eq!(att.counts.decisions, 1);
        assert_eq!(att.counts.helper_questions, 1);
        assert_eq!(att.counts.printer_alerts, 1);
        assert_eq!(att.counts.workboard, 2);
        assert_eq!(att.counts.open_loops, 1);
        assert_eq!(att.total, 6);
        let printer_item = att
            .items
            .iter()
            .find(|i| i.source == "printer_alert")
            .unwrap();
        assert_eq!(printer_item.severity, "high");
        assert_eq!(printer_item.target_view, "print-lab");
        assert!(printer_item.actions.iter().any(|a| a.risk == "confirm"));
        assert!(!att.items.iter().any(|i| i.title == "Old finished card"));
        assert!(!att.items.iter().any(|i| i.title == "Expired"));
        assert!(!att.items.iter().any(|i| i.title == "Dismissed"));
        assert!(!att.items.iter().any(|i| i.title == "Closed"));

        // Live/In-Motion checks.
        let live = &snap.payload.live;
        assert_eq!(live.printers.len(), 1);
        assert!(live.printers[0].active);
        assert_eq!(live.printers[0].target_view, "print-lab");
        assert_eq!(live.printers[0].progress_pct, Some(42.0));
        assert_eq!(live.printers[0].eta_secs, Some(900));
        assert_eq!(live.bg_runs.live_count, 1);
        assert_eq!(live.active_count, 2);

        // What's New/Changed/Ideas checks.
        let wn = &snap.payload.whats_new;
        assert_eq!(wn.app_update.phase, "ready");
        assert_eq!(wn.app_update.target_version.as_deref(), Some("3.17.0"));
        assert_eq!(wn.updates_tile.waiting_count, 3);
        assert!(wn.updates_tile.checked);
        assert_eq!(wn.model_drops.len(), 1);
        assert_eq!(wn.model_drops[0].name, "bracket.3mf");
        assert_eq!(wn.model_drops[0].target_view, "print-lab");
        assert!(wn
            .pulse_posts
            .iter()
            .any(|p| p.title == "Release notes published"));
        assert!(!wn
            .pulse_posts
            .iter()
            .any(|p| p.title.to_ascii_lowercase().contains("failed")));
        assert!(wn.ideas.iter().any(|i| i.title == "I can tidy Downloads"));
        assert!(wn.items.iter().any(|i| i.badge == "updated"));
        assert!(wn.items.iter().any(|i| i.badge == "new"));
        assert!(wn.items.iter().any(|i| i.badge == "idea"));

        // Quick Actions checks.
        let qa = &snap.payload.quick_actions;
        assert!(qa.len() >= 5);
        let review = qa.iter().find(|q| q.id == "review_attention").unwrap();
        assert_eq!(review.badge_count, Some(6));
        let lab = qa.iter().find(|q| q.id == "open_print_lab").unwrap();
        assert_eq!(lab.target_view, "print-lab");
        assert_eq!(lab.badge_count, Some(1));
        assert!(lab.enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only Allow and Cancel print ask first, and a printer's controls name the
    /// saved printer they go to only while Print Lab can reach it.
    #[test]
    fn only_allow_and_cancel_print_ask_first() {
        use nyx_core::print_alerts::{PrintAlertsLedger, SavedPrinter};
        let dir = tmp_dir("one-click");
        let now = 1_750_000_000_000u64;
        let mut paused = BoardCard::new("Deploy check", "", "");
        paused.status = BoardStatus::Blocked;
        paused.run = true;
        write_board(&dir, vec![paused]);

        let key = "192.168.1.50:7125";
        let mut ledger = PrintAlertsLedger::default();
        ledger.printers.insert(
            key.into(),
            SavedPrinter {
                endpoint: key.into(),
                kind: PrinterKind::Moonraker,
                name: "Bench".into(),
                enabled: true,
                api_key: None,
            },
        );
        std::fs::write(
            dir.join(print_alerts::LEDGER_FILE),
            serde_json::to_vec(&ledger).unwrap(),
        )
        .unwrap();
        let alert = |state, kind| {
            print_alerts::alert_card(
                &AlertResult {
                    kind,
                    printer_key: key.into(),
                    status: PrinterStatus {
                        name: "Bench".into(),
                        kind: PrinterKind::Moonraker,
                        state,
                        progress_pct: None,
                        eta_secs: None,
                        filename: None,
                        message: None,
                        camera_path: None,
                        cancelled: false,
                    },
                    camera_enabled: false,
                },
                now - 500,
            )
        };
        let cards = vec![
            alert(PrintState::Paused, AlertKind::Paused),
            alert(PrintState::Printing, AlertKind::Filament),
        ];
        std::fs::write(
            dir.join("updates.json"),
            serde_json::to_string(&cards).unwrap(),
        )
        .unwrap();

        let decision = |id: &str, hard| Decision {
            id: id.into(),
            kind: "permission".into(),
            chat_id: "chat-1".into(),
            what: "Run script".into(),
            full_what: "Run script".into(),
            hard,
        };
        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let items = |print_lab_enabled| {
            collect_with(
                &dir,
                now,
                LiveInputs {
                    decisions: vec![decision("d1", false), decision("d2", true)],
                    helper_ids: HashSet::new(),
                    bg_jobs: Vec::new(),
                    updates_sources: None,
                    update_phase: UpdatePhase::Idle,
                    print_lab_enabled,
                    pulse_enabled: false,
                    telemetry_reader: &fake_telemetry,
                },
            )
            .payload
            .needs_attention
            .items
        };

        let on = items(true);
        let mut risks: Vec<(&str, &str)> = on
            .iter()
            .flat_map(|i| &i.actions)
            .filter(|a| {
                matches!(
                    a.kind.as_str(),
                    "approve" | "printerControl" | "resume" | "openChat"
                )
            })
            .map(|a| (a.label.as_str(), a.risk.as_str()))
            .collect();
        risks.sort_unstable();
        risks.dedup();
        assert_eq!(
            risks,
            [
                ("Allow", "confirm"),
                ("Cancel print", "confirm"),
                ("Open chat", "low"),
                ("Open in chat", "low"),
                ("Pause print", "low"),
                ("Resume print", "low"),
                ("Resume run", "low"),
            ]
        );
        let names = |items: &[AttentionItem]| -> Vec<Option<String>> {
            items
                .iter()
                .filter(|i| i.source == "printer_alert")
                .map(|i| i.control_printer.clone())
                .collect()
        };
        assert_eq!(names(&on), [Some("Bench".into()), Some("Bench".into())]);
        assert_eq!(names(&items(false)), [None, None]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Home hides what was seen, and Pulse keeps those cards. So items already
    /// seen must not take every slot and hold newer kinds back.
    #[test]
    fn whats_new_sends_more_than_home_shows_so_seen_items_cannot_starve_it() {
        let dir = tmp_dir("whats-new-depth");
        let now = 1_750_000_000_000u64;
        let mut cards: Vec<UpdateCard> = (0..7u64)
            .map(|n| {
                ModelOffer {
                    file: ModelFile {
                        path: dir.join(format!("part-{n}.3mf")),
                        name: format!("part-{n}.3mf"),
                        bytes: 2048,
                    },
                    dims: Some([40.0, 30.0, 12.0]),
                    thumb: None,
                }
                .card(None, now - 400 - n)
            })
            .collect();
        cards.extend((0..30u64).map(|n| {
            digest_card(
                &format!("feed:news-{n}"),
                &format!("Release notes {n} published"),
                "New improvements landed.",
                now - 300 - n,
            )
        }));
        cards.push(idea_card(
            "idea:clean-1",
            "I can tidy Downloads",
            "Archive old installers",
            now - 200,
        ));
        std::fs::write(
            dir.join("updates.json"),
            serde_json::to_string_pretty(&cards).unwrap(),
        )
        .unwrap();

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap = collect_with(
            &dir,
            now,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: true,
                telemetry_reader: &fake_telemetry,
            },
        );

        let items = &snap.payload.whats_new.items;
        let count = |source: &str| items.iter().filter(|i| i.source == source).count();
        assert_eq!(count("model_drop"), 7);
        assert_eq!(count("pulse"), 30);
        assert_eq!(count("idea"), 1);
        // The Pulse shortcut's badge still tops out at what Home shows.
        let pulse = snap
            .payload
            .quick_actions
            .iter()
            .find(|q| q.id == "open_pulse")
            .unwrap();
        assert_eq!(pulse.badge_count, Some(6));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source that reports again reuses its card id, so only the seen key
    /// can tell Home that something new happened.
    #[test]
    fn a_repeat_on_the_same_card_gets_a_new_seen_key() {
        use nyx_core::update_feed::automation_failed_card;
        let dir = tmp_dir("whats-new-seen-key");
        let now = 1_750_000_000_000u64;
        let item_at = |created: u64| {
            let card = automation_failed_card("workflow:w1", "Nightly", "Blocked", created);
            std::fs::write(
                dir.join("updates.json"),
                serde_json::to_string_pretty(&vec![card]).unwrap(),
            )
            .unwrap();
            let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
            let snap = collect_with(
                &dir,
                now,
                LiveInputs {
                    decisions: Vec::new(),
                    helper_ids: HashSet::new(),
                    bg_jobs: Vec::new(),
                    updates_sources: None,
                    update_phase: UpdatePhase::Idle,
                    print_lab_enabled: false,
                    pulse_enabled: true,
                    telemetry_reader: &fake_telemetry,
                },
            );
            snap.payload.whats_new.items[0].clone()
        };
        let first = item_at(now - 9_000);
        let again = item_at(now - 1_000);
        assert_eq!(first.id, "pulse:fail-workflow:w1");
        assert_eq!(again.id, first.id);
        assert_eq!(first.seen_key, "pulse:fail-workflow:w1@1749999991000");
        assert_eq!(again.seen_key, "pulse:fail-workflow:w1@1749999999000");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dismiss_open_loop_persists_and_hides_item() {
        let dir = tmp_dir("dismiss-loop");
        let now = 1_750_000_000_000u64;
        anticipation::save(
            &dir,
            &OpenLoopsStore {
                loops: vec![OpenLoop {
                    key: "check-logs".into(),
                    summary: "Check gateway logs".into(),
                    status: LoopStatus::Open,
                    opened_ms: now - 5_000,
                    expires_ms: now + 60_000,
                    closed_ms: None,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();

        assert!(dismiss_open_loop(&dir, "   ", now).is_err());
        assert!(dismiss_open_loop(&dir, "open_loop:", now).is_err());

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let before = collect_with(
            &dir,
            now,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        assert_eq!(before.payload.needs_attention.counts.open_loops, 1);

        dismiss_open_loop(&dir, "open_loop:check-logs", now).unwrap();

        let after = collect_with(
            &dir,
            now + 1_000,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        assert_eq!(after.payload.needs_attention.counts.open_loops, 0);
        assert!(after.payload.needs_attention.items.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_open_loops_file_filters_echoes_sensitive_dismissed_and_expired_without_touching_learn_files(
    ) {
        let dir = tmp_dir("legacy-filter");
        let learn_dir = dir.join("learn");
        std::fs::create_dir_all(&learn_dir).unwrap();
        let unrelated_path = learn_dir.join("beliefs.json");
        let unrelated_bytes = r#"{"keep":true}"#;
        std::fs::write(&unrelated_path, unrelated_bytes).unwrap();

        let now = 1_750_000_000_000u64;
        let legacy_json = serde_json::json!({
            "loops": [
                {
                    "key": "shot-overwhelmed",
                    "summary": "Check if user feels less overwhelmed by SpaceX/Grok 4.8 news...",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "shot-waiting",
                    "summary": "Waiting on Grok usage to reset before getting more done.",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "shot-upgrades",
                    "summary": "Four upgrades carded; waiting until more is sorted and Claude's work lands.",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "shot-fire",
                    "summary": "Job hunting while employer builds a case to fire them.",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "tier-b",
                    "summary": "Follow up on feeling overwhelmed after therapy",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "dismissed-bare",
                    "summary": "Verify nozzle offset before print",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "dismissed-prefixed",
                    "summary": "Check extruder tension knob",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "growth-rejected-loop",
                    "summary": "Inspect filament sensor wiring",
                    "status": "open",
                    "openedMs": now - 1_000,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "expired-old",
                    "summary": "Review old benchmark log",
                    "status": "open",
                    "openedMs": now - anticipation::UNCONFIRMED_EXPIRE_MS,
                    "expiresMs": now + 100_000
                },
                {
                    "key": "valid-legacy",
                    "summary": "Review PR #3555 camera reconnect fixes",
                    "status": "open",
                    "openedMs": now - 10_000,
                    "expiresMs": now + 100_000
                }
            ],
            "dismissed": ["dismissed-bare", "anticipate:loop:dismissed-prefixed"],
            "growthRejected": ["loop:growth-rejected-loop"]
        });
        std::fs::write(
            anticipation::open_loops_path(&dir),
            serde_json::to_string_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap = collect_with(
            &dir,
            now,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        let loop_titles: Vec<&str> = snap
            .payload
            .needs_attention
            .items
            .iter()
            .filter(|i| i.source == "open_loop")
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(loop_titles, vec!["Review PR #3555 camera reconnect fixes"]);
        assert_eq!(
            std::fs::read_to_string(&unrelated_path).unwrap(),
            unrelated_bytes
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dismiss_from_home_hides_across_surfaces_and_survives_replay() {
        let dir = tmp_dir("dismiss-cross-surface");
        let now = 1_750_000_000_000u64;
        let draft = anticipation::LoopDraft {
            key: "verify-mesh".into(),
            next_action: Some("Run K2 bed mesh calibration".into()),
            status: "open".into(),
            ..Default::default()
        };
        anticipation::update_store(&dir, |store| {
            anticipation::ingest(store, std::slice::from_ref(&draft), &[], now);
            Ok(())
        })
        .unwrap();

        dismiss_open_loop(&dir, "open_loop:verify-mesh", now + 1_000).unwrap();

        // Replay the same open loop after restart.
        anticipation::update_store(&dir, |store| {
            anticipation::ingest(store, std::slice::from_ref(&draft), &[], now + 2_000);
            Ok(())
        })
        .unwrap();

        let reloaded = anticipation::load(&dir);
        let gate = anticipation::Gate {
            quiet: false,
            gaming: false,
            budget_room: 3,
        };
        assert!(anticipation::chips(&reloaded, gate, 10, now + 3_000).is_empty());
        assert!(anticipation::conversation_candidates(&reloaded, now + 3_000).is_empty());

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap = collect_with(
            &dir,
            now + 3_000,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        assert_eq!(snap.payload.needs_attention.counts.open_loops, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_loops_dedup_against_workboard_and_inbox() {
        let dir = tmp_dir("cross-dedup");
        let now = 1_750_000_000_000u64;

        let mut wb_card = BoardCard::new("Fix K2 extrusion", "Check nozzle", "");
        wb_card.status = BoardStatus::Blocked;
        wb_card.updated_ms = now - 1_000;
        write_board(&dir, vec![wb_card]);

        let mut store = OpenLoopsStore::default();
        anticipation::ingest(
            &mut store,
            &[
                anticipation::LoopDraft {
                    key: "wb-dup".into(),
                    next_action: Some("Fix the K2 extrusion!".into()),
                    status: "open".into(),
                    ..Default::default()
                },
                anticipation::LoopDraft {
                    key: "inbox-dup".into(),
                    next_action: Some("Run build script".into()),
                    status: "open".into(),
                    ..Default::default()
                },
                anticipation::LoopDraft {
                    key: "unique".into(),
                    next_action: Some("Review camera reconnect logs".into()),
                    status: "open".into(),
                    ..Default::default()
                },
            ],
            &[],
            now,
        );
        anticipation::save(&dir, &store).unwrap();

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap = collect_with(
            &dir,
            now,
            LiveInputs {
                decisions: vec![Decision {
                    id: "d1".into(),
                    kind: "permission".into(),
                    chat_id: "chat-1".into(),
                    what: "Run build script".into(),
                    full_what: "Run build script".into(),
                    hard: false,
                }],
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        let loop_titles: Vec<&str> = snap
            .payload
            .needs_attention
            .items
            .iter()
            .filter(|i| i.source == "open_loop")
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(loop_titles, vec!["Review camera reconnect logs"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_snooze_and_accept_round_trip_with_fake_clock() {
        let dir = tmp_dir("pin-snooze-accept");
        let t0 = 1_750_000_000_000u64;
        let hour = 60 * 60 * 1000u64;
        let mut store = OpenLoopsStore::default();
        anticipation::ingest(
            &mut store,
            &[anticipation::LoopDraft {
                key: "check-logs".into(),
                next_action: Some("Check gateway logs".into()),
                why_now: Some("Timeout seen in last run".into()),
                target_artifact: Some("gateway.log".into()),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            t0,
        );
        anticipation::save(&dir, &store).unwrap();

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap_at = |ts| {
            collect_with(
                &dir,
                ts,
                LiveInputs {
                    decisions: Vec::new(),
                    helper_ids: HashSet::new(),
                    bg_jobs: Vec::new(),
                    updates_sources: None,
                    update_phase: UpdatePhase::Idle,
                    print_lab_enabled: false,
                    pulse_enabled: false,
                    telemetry_reader: &fake_telemetry,
                },
            )
        };

        // Pin starts 14d window once; survives past 72h.
        assert!(pin_open_loop(&dir, "open_loop:check-logs", true, t0 + hour).unwrap());
        let pinned_snap = snap_at(t0 + 80 * hour);
        let row = &pinned_snap.payload.needs_attention.items[0];
        assert!(row.pinned);
        assert_eq!(row.why_now.as_deref(), Some("Timeout seen in last run"));
        assert_eq!(row.target_artifact.as_deref(), Some("gateway.log"));
        let labels: Vec<&str> = row.actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, vec!["Continue", "Pinned", "Snooze", "Dismiss"]);

        // Re-pin after unpinning before 72h keeps the original extended_window_start_ms.
        assert!(!pin_open_loop(&dir, "check-logs", false, t0 + 2 * hour).unwrap());
        assert!(pin_open_loop(&dir, "check-logs", true, t0 + 50 * hour).unwrap());
        let after_repin = anticipation::load(&dir);
        assert_eq!(
            after_repin.loops[0].extended_window_start_ms,
            Some(t0 + hour)
        );
        assert_eq!(
            after_repin.loops[0].expires_ms,
            t0 + hour + anticipation::EXTENDED_EXPIRE_MS
        );

        // Snooze with default 24h hides immediately and returns at until_ms.
        let until = snooze_open_loop(&dir, "check-logs", None, t0 + 80 * hour).unwrap();
        assert_eq!(until, t0 + 80 * hour + anticipation::DEFAULT_SNOOZE_MS);
        assert_eq!(
            snap_at(t0 + 81 * hour)
                .payload
                .needs_attention
                .counts
                .open_loops,
            0
        );
        assert_eq!(snap_at(until).payload.needs_attention.counts.open_loops, 1);

        // Custom snooze & accept idempotency.
        let custom =
            snooze_open_loop(&dir, "check-logs", Some(t0 + 120 * hour), t0 + 105 * hour).unwrap();
        assert_eq!(custom, t0 + 120 * hour);
        assert!(accept_open_loop(&dir, "check-logs", t0 + 121 * hour).unwrap());
        let accepted_store = anticipation::load(&dir);
        assert!(accepted_store.loops[0].accepted);
        assert_eq!(
            accepted_store.loops[0].extended_window_start_ms,
            Some(t0 + hour)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_round_trip_and_corruption_fallback() {
        let dir = tmp_dir("snapshot");
        assert!(read_snapshot(&dir).is_none());

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let written = collect_with(
            &dir,
            42_000,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        assert!(snapshot_path(&dir).is_file());
        let read_back = read_snapshot(&dir).expect("snapshot should round-trip");
        assert!(read_back.stale);
        assert_eq!(read_back.version, SNAPSHOT_VERSION);
        assert_eq!(read_back.updated_at_ms, 42_000);
        assert_eq!(read_back.payload, written.payload);

        std::fs::write(snapshot_path(&dir), "{ not json").unwrap();
        assert!(read_snapshot(&dir).is_none());

        let bad_version = serde_json::json!({
            "version": 999,
            "updatedAtMs": 42_000,
            "stale": false,
            "payload": written.payload,
        });
        std::fs::write(
            snapshot_path(&dir),
            serde_json::to_string(&bad_version).unwrap(),
        )
        .unwrap();
        assert!(read_snapshot(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Paused and failed unreviewed Agent Inbox runs surface in Needs attention;
    /// reviewed or still-running ones stay out so Home's "All clear" stays honest.
    #[test]
    fn agent_inbox_paused_and_failed_join_needs_attention() {
        use nyx_core::bg_runs::{NewRun, Status, Store};

        let dir = tmp_dir("agent-inbox-attention");
        let ws = tmp_dir("agent-inbox-ws");
        let store = Store::open(&dir).unwrap();
        let seed = |task: &str, chat: &str| {
            store
                .create(
                    NewRun {
                        idempotency_key: None,
                        conversation_id: Some(chat.into()),
                        task: task.into(),
                        model: "grok-4.7".into(),
                        workspace: ws.clone(),
                        scratch: false,
                        browser: false,
                    },
                    |_, id, key| format!("bg-{id}-{key}"),
                )
                .unwrap()
                .0
                .id
        };
        let paused = seed("find the ferry time", "shell-paused");
        let failed = seed("count the bolts", "shell-failed");
        let running = seed("still going", "shell-running");
        let reviewed = seed("already seen", "shell-reviewed");
        store
            .update(paused, |r| {
                r.status = Status::Paused;
                r.result = "Paused — the AI model isn't reachable right now.".into();
                Ok(())
            })
            .unwrap();
        store
            .update(failed, |r| {
                r.status = Status::Failed;
                r.result = "The model returned an error.".into();
                Ok(())
            })
            .unwrap();
        store
            .update(reviewed, |r| {
                r.status = Status::Failed;
                r.reviewed = true;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.get(running).unwrap().status, Status::Running);

        let fake_telemetry = |name: &str| Err(format!("offline: {name}"));
        let snap = collect_with(
            &dir,
            1_750_000_000_000,
            LiveInputs {
                decisions: Vec::new(),
                helper_ids: HashSet::new(),
                bg_jobs: Vec::new(),
                updates_sources: None,
                update_phase: UpdatePhase::Idle,
                print_lab_enabled: false,
                pulse_enabled: false,
                telemetry_reader: &fake_telemetry,
            },
        );
        let att = &snap.payload.needs_attention;
        assert_eq!(att.counts.agent_inbox, 2);
        assert_eq!(att.total, 2);
        assert!(!att.items.iter().any(|i| i.title == "still going"));
        assert!(!att.items.iter().any(|i| i.title == "already seen"));

        let paused_row = att
            .items
            .iter()
            .find(|i| i.id == format!("agent_inbox:{paused}"))
            .expect("paused run");
        assert_eq!(paused_row.source, "agent_inbox");
        assert_eq!(paused_row.title, "find the ferry time");
        assert_eq!(paused_row.detail.as_deref(), Some("Paused"));
        assert_eq!(paused_row.severity, "high");
        assert_eq!(paused_row.target_view, "chat");
        assert_eq!(paused_row.target_id.as_deref(), Some("shell-paused"));
        let paused_actions: Vec<&str> = paused_row.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(paused_actions, vec!["resume", "open_chat", "dismiss"]);

        let failed_row = att
            .items
            .iter()
            .find(|i| i.id == format!("agent_inbox:{failed}"))
            .expect("failed run");
        assert_eq!(failed_row.detail.as_deref(), Some("Failed"));
        assert_eq!(failed_row.severity, "normal");
        let failed_actions: Vec<&str> = failed_row.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(failed_actions, vec!["open_chat", "dismiss"]);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
