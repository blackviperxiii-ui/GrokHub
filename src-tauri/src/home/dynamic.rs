//! Contextual Home tiles. They are appended after the saved core slots, so
//! appearing and disappearing never moves a core tile.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use nyx_core::creality::{Fleet, Link};
use nyx_core::home::{TileAction, TileRow, TileText, TileView, Tone};
use nyx_core::print_alerts::{self, PrintAlertsLedger};
use nyx_core::update_feed::{CardReaction, UpdateCard, UpdateStatus};

use super::{Slot, Sources, Tile, Viewer};
use crate::workboard;

const PRINTER_EVERY: Duration = Duration::from_secs(10);
const ROWS: usize = 4;

#[derive(Debug, Clone, Default, PartialEq)]
struct Reading {
    at: u64,
    state: String,
    file: Option<String>,
    progress: Option<f32>,
    detail: Option<String>,
}

#[derive(Default)]
struct PrinterCache {
    started: Option<Instant>,
    running: bool,
    readings: HashMap<String, Reading>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, PrinterCache>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, PrinterCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
struct Printer {
    name: String,
    key: String,
    lan: bool,
    ledger: Option<Reading>,
}

fn printers(config_dir: &Path) -> Vec<Printer> {
    let ledger: PrintAlertsLedger =
        std::fs::read_to_string(config_dir.join(print_alerts::LEDGER_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
    Fleet::load(config_dir)
        .unwrap_or_default()
        .known(config_dir)
        .into_iter()
        .map(|(name, target)| {
            let (key, lan, saved) = match &target.link {
                Link::Lan { ip, .. } => {
                    let saved = ledger.printers.iter().find_map(|(id, p)| {
                        let at = p.endpoint.parse::<SocketAddr>().ok()?;
                        (p.enabled && at.ip() == *ip).then_some(id)
                    });
                    let saved = saved.and_then(|id| {
                        print_alerts::last_state(&ledger, id).map(|s| Reading {
                            at: ledger.last_poll_ms,
                            state: s.label().to_string(),
                            ..Reading::default()
                        })
                    });
                    (format!("{name}\n{ip}"), true, saved)
                }
                Link::Usb { path } => (format!("{name}\n{}", path.display()), false, None),
            };
            Printer {
                name,
                key,
                lan,
                ledger: saved,
            }
        })
        .collect()
}

fn print_status(state: &str) -> Option<(&'static str, Tone)> {
    match state {
        "getting ready" => Some(("Getting ready", Tone::Normal)),
        "printing" => Some(("Printing", Tone::Normal)),
        "paused" => Some(("Paused", Tone::Warn)),
        "reporting a fault" | "failed" => Some(("Failed", Tone::Alert)),
        "out of filament" => Some(("Out of filament", Tone::Alert)),
        _ => None,
    }
}

struct Running(PathBuf);

impl Drop for Running {
    fn drop(&mut self) {
        let mut all = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = all.get_mut(&self.0) {
            c.running = false;
            c.started = Some(Instant::now());
        }
    }
}

fn refresh_printers(config_dir: &Path, list: &[Printer]) {
    let lan: Vec<Printer> = list.iter().filter(|p| p.lan).cloned().collect();
    if lan.is_empty() || cfg!(test) {
        return;
    }
    {
        let mut all = cache().lock().unwrap_or_else(|e| e.into_inner());
        let c = all.entry(config_dir.to_path_buf()).or_default();
        let new_printer = lan.iter().any(|p| !c.readings.contains_key(&p.key));
        let due = c.started.is_none_or(|t| t.elapsed() >= PRINTER_EVERY);
        if c.running || !(due || new_printer) {
            return;
        }
        c.running = true;
        c.started = Some(Instant::now());
    }
    let dir = config_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("home-printers".into())
        .spawn(move || {
            let guard = Running(dir.clone());
            let mut readings = HashMap::new();
            for chunk in lan.chunks(4) {
                let got: Vec<_> = std::thread::scope(|s| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|p| {
                            let dir = &dir;
                            s.spawn(move || (p, crate::print_lab::telemetry_view(dir, &p.name)))
                        })
                        .collect();
                    handles.into_iter().filter_map(|h| h.join().ok()).collect()
                });
                for (p, result) in got {
                    let at = nyx_core::now_ms();
                    let reading = match result {
                        Ok(t) if t.reachable => Reading {
                            at,
                            state: t.state.unwrap_or_default(),
                            file: t.file,
                            progress: t.progress_pct,
                            detail: t.message,
                        },
                        _ => {
                            let previous = {
                                let all = cache().lock().unwrap_or_else(|e| e.into_inner());
                                all.get(&dir)
                                    .and_then(|c| c.readings.get(&p.key))
                                    .cloned()
                                    .or_else(|| p.ledger.clone())
                            };
                            match previous {
                                Some(prev) if print_status(&prev.state).is_some() => Reading {
                                    at,
                                    state: "failed".into(),
                                    detail: Some("The printer stopped answering.".into()),
                                    ..prev
                                },
                                _ => Reading {
                                    at,
                                    state: "idle".into(),
                                    ..Reading::default()
                                },
                            }
                        }
                    };
                    readings.insert(p.key.clone(), reading);
                }
            }
            {
                let mut all = cache().lock().unwrap_or_else(|e| e.into_inner());
                all.entry(dir.clone()).or_default().readings = readings;
            }
            drop(guard);
        });
    if spawned.is_err() {
        drop(Running(config_dir.to_path_buf()));
    }
}

fn printer_view(config_dir: &Path) -> Option<TileView> {
    let list = printers(config_dir);
    if list.is_empty() {
        return None;
    }
    refresh_printers(config_dir, &list);
    let cached = {
        let all = cache().lock().unwrap_or_else(|e| e.into_inner());
        all.get(config_dir)
            .map(|c| c.readings.clone())
            .unwrap_or_default()
    };
    let snapshot = crate::home_center::read_snapshot(config_dir);
    let mut active: Vec<(String, Reading)> = Vec::new();
    for p in &list {
        let mut candidates: Vec<Reading> = Vec::new();
        candidates.extend(cached.get(&p.key).cloned());
        candidates.extend(p.ledger.clone());
        if let Some(snap) = &snapshot {
            if let Some(t) = snap
                .payload
                .live
                .printers
                .iter()
                .find(|t| t.name == p.name && t.reachable)
            {
                candidates.push(Reading {
                    at: snap.updated_at_ms,
                    state: t.state.clone().unwrap_or_default(),
                    file: t.file.clone(),
                    progress: t.progress_pct,
                    detail: None,
                });
            }
        }
        // On equal timestamps the first candidate (this module's own read) wins.
        let mut newest: Option<Reading> = None;
        for c in candidates {
            if newest.as_ref().is_none_or(|n| c.at > n.at) {
                newest = Some(c);
            }
        }
        if let Some(r) = newest {
            if print_status(&r.state).is_some() {
                active.push((p.name.clone(), r));
            }
        }
    }
    // Errors first, then paused prints, then running ones.
    active.sort_by_key(|(_, r)| match r.state.as_str() {
        "reporting a fault" | "failed" | "out of filament" => 0,
        "paused" => 1,
        _ => 2,
    });
    let (name, first) = active.first()?;
    let (status, tone) = print_status(&first.state)?;
    let open = TileAction::Nav {
        page: "print-lab".into(),
        entity_id: None,
        anchor_id: Some("printers".into()),
    };
    let pct = |r: &Reading| {
        r.progress
            .filter(|p| p.is_finite())
            .map(|p| p.clamp(0.0, 100.0).round() as u8)
    };
    let mut text = TileText::new(status, name.clone(), tone);
    let detail = match (tone, &first.detail, &first.file) {
        (Tone::Alert, Some(d), _) if !d.trim().is_empty() => Some(d.clone()),
        (_, _, Some(f)) if !f.trim().is_empty() => Some(f.clone()),
        (_, Some(d), _) if !d.trim().is_empty() => Some(d.clone()),
        _ => None,
    };
    if let Some(d) = detail {
        text = text.detail(nyx_core::redact_secrets(&d));
    }
    let rows = active
        .iter()
        .take(ROWS)
        .map(|(name, r)| {
            let (status, tone) = print_status(&r.state).unwrap_or(("", Tone::Normal));
            let value = match pct(r) {
                Some(p) => format!("{status} · {p}%"),
                None => status.to_string(),
            };
            TileRow::new(name.clone(), value, tone).on_tap(open.clone())
        })
        .collect();
    let mut view = TileView::ready(text)
        .tag("LIVE")
        .rows(rows)
        .primary("Open Print Lab", open.clone())
        .on_tap(open);
    if let Some(p) = pct(first) {
        view = view.progress(p);
    }
    Some(view)
}

fn runs_view(src: &Sources<'_>) -> Option<TileView> {
    let mut rows: Vec<TileRow> = Vec::new();
    let desktop = matches!(src.viewer, Viewer::Desktop);
    if let Ok(page) = workboard::load(src.config_dir) {
        let mut cards: Vec<_> = page
            .columns
            .iter()
            .filter(|c| c.lane != workboard::Lane::Done)
            .flat_map(|c| c.cards.iter().map(move |card| (c.lane, card)))
            .filter(|(_, card)| {
                card.archived_ms == 0
                    && (desktop
                        || card
                            .chat
                            .as_deref()
                            .is_some_and(|id| !id.is_empty() && src.viewer.sees(id)))
            })
            .collect();
        cards.sort_by_key(|(_, card)| std::cmp::Reverse(card.updated_ms));
        for (lane, card) in cards {
            let failed = !card.running
                && (card.steps.iter().any(|s| s.status == "failed")
                    || card
                        .mission
                        .as_ref()
                        .and_then(|m| m.outcome.as_ref())
                        .is_some_and(|o| o.result == "failure"));
            let (status, tone) = if failed {
                ("Failed", Tone::Alert)
            } else if lane == workboard::Lane::Blocked {
                ("Blocked", Tone::Warn)
            } else {
                continue;
            };
            let action = match &card.chat {
                Some(chat) if !chat.is_empty() && src.viewer.sees(chat) => {
                    TileAction::OpenChat { id: chat.clone() }
                }
                _ => TileAction::nav_to("workboard", &card.id),
            };
            rows.push(TileRow::new(card.title.clone(), status, tone).on_tap(action));
        }
    }
    if desktop {
        for title in crate::bg_runs::failed_runs(src.config_dir) {
            rows.push(
                TileRow::new(title, "Failed", Tone::Alert).on_tap(TileAction::nav("workboard")),
            );
        }
        #[cfg(desktop)]
        for r in crate::routines_page::rows(src.config_dir) {
            if r.on && r.last_ok == Some(false) {
                rows.push(
                    TileRow::new(r.name, "Failed", Tone::Alert)
                        .on_tap(TileAction::nav("automations")),
                );
            }
        }
    }
    let n = rows.len();
    let first = rows.first()?.clone();
    let failures = rows.iter().filter(|r| r.value == "Failed").count();
    let caption = if failures == n {
        if n == 1 {
            "run failed"
        } else {
            "runs failed"
        }
    } else if failures == 0 {
        if n == 1 {
            "run blocked"
        } else {
            "runs blocked"
        }
    } else {
        "runs need attention"
    };
    let tone = if failures > 0 {
        Tone::Alert
    } else {
        Tone::Warn
    };
    let open = if desktop {
        TileAction::nav("workboard")
    } else {
        first
            .tap
            .clone()
            .unwrap_or_else(|| TileAction::nav("workboard"))
    };
    rows.truncate(ROWS);
    Some(
        TileView::ready(TileText::new(n.to_string(), caption, tone).detail(first.label))
            .tag("LIVE")
            .rows(rows)
            .primary("Review", open.clone())
            .on_tap(open),
    )
}

fn new_idea(card: &UpdateCard, now: u64) -> bool {
    nyx_core::pulse::is_idea_card(card)
        && card.status == UpdateStatus::Unread
        && nyx_core::pulse::pulse_visible(card, now)
        && !nyx_core::pulse::idea_retired(card, now)
        && card.expires_at.is_none_or(|at| now < at || card.modified)
        && !card.built
        && !card.pulse.off_home
        && card.reaction != Some(CardReaction::Down)
        && !print_alerts::is_print_alert_card(card)
        && card.pulse.print_alert.is_none()
}

fn ideas_view(cards: &[UpdateCard], now: u64) -> Option<TileView> {
    let mut ideas: Vec<&UpdateCard> = cards.iter().filter(|c| new_idea(c, now)).collect();
    ideas.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    let first = *ideas.first()?;
    let n = ideas.len();
    let open = TileAction::nav_to("pulse", &first.id);
    let mut text = TileText::new(
        n.to_string(),
        if n == 1 { "new idea" } else { "new ideas" },
        Tone::Normal,
    )
    .detail(first.title.clone());
    text.detail = text.detail.map(|d| nyx_core::redact_secrets(&d));
    let rows = ideas
        .iter()
        .take(ROWS)
        .map(|c| {
            TileRow::new(nyx_core::redact_secrets(&c.title), "New", Tone::Normal)
                .on_tap(TileAction::nav_to("pulse", &c.id))
        })
        .collect();
    Some(
        TileView::ready(text)
            .tag("NEW")
            .rows(rows)
            .primary("Open Pulse", open.clone())
            .on_tap(open),
    )
}

fn slot(slot: &'static str, name: &str, purpose: &str, view: TileView, now: u64) -> Slot {
    Slot {
        slot,
        size: "medium",
        module: slot.to_string(),
        name: name.to_string(),
        purpose: purpose.to_string(),
        tile: Tile::View { view: view.at(now) },
        refresh_secs: Some(10),
    }
}

pub(super) fn slots(src: &Sources<'_>) -> Vec<Slot> {
    let now = src.clock.now_ms;
    let desktop = matches!(src.viewer, Viewer::Desktop);
    let mut out = Vec::new();
    if desktop && src.caps.print_lab {
        if let Some(v) = printer_view(src.config_dir) {
            out.push(slot(
                "dynamic-printer",
                "3D Printer",
                "Prints that are running, paused or need attention",
                v,
                now,
            ));
        }
    }
    if let Some(v) = runs_view(src) {
        out.push(slot(
            "dynamic-runs",
            "Runs needing attention",
            "Failed or blocked runs",
            v,
            now,
        ));
    }
    if desktop && src.caps.pulse {
        let cards = crate::pulse::cards(src.config_dir).unwrap_or_default();
        if let Some(v) = ideas_view(&cards, now) {
            out.push(slot(
                "dynamic-pulse",
                "New Pulse ideas",
                "Pulse ideas you haven't opened yet",
                v,
                now,
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{layout_page, load_layout, save_pick};
    use super::*;
    use nyx_core::home::{HomeLayout, HomePreset, HOME_LAYOUT_FILE};
    use nyx_core::print_alerts::PrintState;
    use nyx_core::{BoardCard, BoardStatus};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    const NOW: u64 = 40 * 86_400_000;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let d = std::env::temp_dir().join(format!(
                "grokhub-home-dynamic-{}-{}-{}",
                std::process::id(),
                nyx_core::now_ms(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sources<'a>(d: &'a Path, settings: &'a crate::settings::ShellSettings) -> Sources<'a> {
        let mut caps = crate::capabilities::current();
        caps.print_lab = true;
        caps.pulse = true;
        Sources {
            config_dir: d,
            workspace: d,
            settings,
            caps,
            clock: nyx_core::LocalClock {
                now_ms: NOW,
                weekday: 1,
                hour: 9,
                minute: 0,
            },
            viewer: Viewer::Desktop,
            conversation_id: None,
        }
    }

    fn printer(d: &Path, state: PrintState) {
        let mut ledger = PrintAlertsLedger {
            last_poll_ms: NOW,
            ..PrintAlertsLedger::default()
        };
        ledger.printers.insert(
            "p1".into(),
            print_alerts::SavedPrinter {
                endpoint: "127.0.0.1:7125".into(),
                kind: print_alerts::PrinterKind::Moonraker,
                name: "Bench printer".into(),
                enabled: true,
                api_key: None,
            },
        );
        print_alerts::record_state(&mut ledger, "p1", state);
        fs::write(
            d.join(print_alerts::LEDGER_FILE),
            serde_json::to_string(&ledger).unwrap(),
        )
        .unwrap();
    }

    fn board(d: &Path, cards: &[BoardCard]) {
        let path = nyx_core::work_run::board_path(d);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_string(cards).unwrap()).unwrap();
    }

    fn ideas(d: &Path, cards: &[UpdateCard]) {
        fs::write(
            d.join("updates.json"),
            serde_json::to_string(cards).unwrap(),
        )
        .unwrap();
    }

    fn dynamic_ids(src: &Sources<'_>) -> Vec<&'static str> {
        layout_page(src)
            .slots
            .iter()
            .filter(|s| s.slot.starts_with("dynamic-"))
            .map(|s| s.slot)
            .collect()
    }

    fn view_of<'a>(page: &'a super::super::Page, id: &str) -> &'a TileView {
        match &page.slots.iter().find(|s| s.slot == id).unwrap().tile {
            Tile::View { view } => view,
            other => panic!("unexpected tile {other:?}"),
        }
    }

    #[test]
    fn printer_tile_shows_active_paused_and_failed_prints_and_collapses_when_idle() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let src = sources(&d.0, &settings);
        let core: Vec<_> = layout_page(&src)
            .slots
            .into_iter()
            .map(|s| (s.slot, s.module))
            .collect();
        assert_eq!(core.len(), 7);
        for (state, expected) in [
            (PrintState::Printing, Some("Printing")),
            (PrintState::Paused, Some("Paused")),
            (PrintState::Error, Some("Failed")),
            (PrintState::Filament, Some("Out of filament")),
            (PrintState::Idle, None),
            (PrintState::Complete, None),
        ] {
            printer(&d.0, state);
            let page = layout_page(&src);
            let now: Vec<_> = page
                .slots
                .iter()
                .filter(|s| !s.slot.starts_with("dynamic-"))
                .map(|s| (s.slot, s.module.clone()))
                .collect();
            assert_eq!(now, core);
            match expected {
                Some(text) => {
                    assert_eq!(page.slots[7].slot, "dynamic-printer");
                    let v = view_of(&page, "dynamic-printer");
                    assert_eq!(v.text.big, text);
                    assert_eq!(v.text.caption, "Bench printer");
                }
                None => assert_eq!(page.slots.len(), 7),
            }
        }
    }

    #[test]
    fn newer_live_printer_reading_replaces_the_stored_one() {
        let d = Dir::new();
        printer(&d.0, PrintState::Printing);
        let key = printers(&d.0)[0].key.clone();
        let put = |at, state: &str| {
            cache()
                .lock()
                .unwrap()
                .entry(d.0.clone())
                .or_default()
                .readings
                .insert(
                    key.clone(),
                    Reading {
                        at,
                        state: state.into(),
                        file: Some("bracket.gcode".into()),
                        progress: Some(42.0),
                        detail: None,
                    },
                );
        };
        put(NOW + 1, "printing");
        let v = printer_view(&d.0).unwrap();
        assert_eq!(v.progress, Some(42));
        assert_eq!(v.rows[0].value, "Printing · 42%");
        assert_eq!(v.text.detail.as_deref(), Some("bracket.gcode"));
        put(NOW + 2, "idle");
        assert!(printer_view(&d.0).is_none());
        put(NOW - 1, "idle");
        assert_eq!(printer_view(&d.0).unwrap().text.big, "Printing");
        cache().lock().unwrap().remove(&d.0);
    }

    #[test]
    fn failed_and_blocked_runs_and_new_ideas_appear_only_while_active() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let mut src = sources(&d.0, &settings);
        assert!(dynamic_ids(&src).is_empty());

        let mut blocked = BoardCard::new("Connect the device", "", "");
        blocked.status = BoardStatus::Blocked;
        blocked.updated_ms = NOW;
        let mut failed = BoardCard::new("Build the package", "", "");
        failed.status = BoardStatus::InProgress;
        failed.updated_ms = NOW - 1;
        failed.steps = vec![nyx_core::work_item::WorkStep::new(
            "Compile",
            nyx_core::work_item::StepStatus::Failed,
        )];
        let mut done = BoardCard::new("Finished work", "", "");
        done.status = BoardStatus::Done;
        done.steps = failed.steps.clone();
        board(&d.0, &[blocked.clone(), failed.clone(), done]);

        let idea = nyx_core::update_feed::idea_card("idea-1", "Sort the downloads", "", NOW - 10);
        ideas(&d.0, std::slice::from_ref(&idea));

        let page = layout_page(&src);
        assert_eq!(dynamic_ids(&src), vec!["dynamic-runs", "dynamic-pulse"]);
        let runs = view_of(&page, "dynamic-runs");
        assert_eq!(runs.text.big, "2");
        assert_eq!(
            runs.rows
                .iter()
                .map(|r| (r.label.as_str(), r.value.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("Connect the device", "Blocked"),
                ("Build the package", "Failed")
            ]
        );
        let pulse = view_of(&page, "dynamic-pulse");
        assert_eq!(pulse.rows[0].label, "Sort the downloads");
        assert_eq!(pulse.tap, Some(TileAction::nav_to("pulse", &idea.id)));

        printer(&d.0, PrintState::Printing);
        let none = |_: &str| false;
        src.viewer = Viewer::Web(&none);
        assert!(dynamic_ids(&src).is_empty());
        src.viewer = Viewer::Desktop;
        printer(&d.0, PrintState::Idle);

        blocked.status = BoardStatus::Todo;
        failed.status = BoardStatus::Done;
        board(&d.0, &[blocked, failed]);
        let mut opened = idea.clone();
        opened.status = UpdateStatus::Opened;
        let mut dismissed = idea.clone();
        dismissed.status = UpdateStatus::Dismissed;
        let mut snoozed = idea.clone();
        snoozed.pulse.snoozed_until = NOW + 1000;
        let mut expired = idea;
        expired.expires_at = Some(NOW);
        ideas(&d.0, &[opened, dismissed, snoozed, expired]);
        assert!(dynamic_ids(&src).is_empty());
    }

    #[test]
    fn failed_background_runs_show_until_a_later_run_replaces_them() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let src = sources(&d.0, &settings);
        let wait = |id: u64| {
            let start = Instant::now();
            loop {
                match crate::bg_runs::job_phase(id) {
                    Some(crate::bg_runs::BgJobPhase::Running) => {
                        assert!(start.elapsed() < Duration::from_secs(10));
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    _ => break,
                }
            }
        };
        let first = crate::bg_runs::start_job("Slice model", |_| Err("bad mesh".into())).unwrap();
        wait(first.id());
        let page = layout_page(&src);
        assert_eq!(view_of(&page, "dynamic-runs").rows[0].label, "Slice model");
        let second = crate::bg_runs::start_job("Slice model", |_| Ok("done".into())).unwrap();
        wait(second.id());
        assert!(dynamic_ids(&src).is_empty());
    }

    #[test]
    fn saved_failed_background_runs_show_until_reviewed() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let src = sources(&d.0, &settings);
        let store = nyx_core::bg_runs::Store::open(&d.0).unwrap();
        let (run, _) = store
            .create(
                nyx_core::bg_runs::NewRun {
                    idempotency_key: None,
                    conversation_id: None,
                    task: "Export the report".into(),
                    model: "test-model".into(),
                    workspace: d.0.clone(),
                    scratch: false,
                    browser: false,
                },
                |_, id, _| format!("saved-session-{id}"),
            )
            .unwrap();
        store
            .finish(run.id, &nyx_core::BgEnd::Failed("disk full".into()), "")
            .unwrap();
        let page = layout_page(&src);
        assert_eq!(dynamic_ids(&src), vec!["dynamic-runs"]);
        assert_eq!(
            view_of(&page, "dynamic-runs").rows[0].label,
            "Export the report"
        );

        store
            .update(run.id, |r| {
                r.reviewed = true;
                Ok(())
            })
            .unwrap();
        assert!(dynamic_ids(&src).is_empty());
    }

    #[test]
    fn fresh_reordered_and_reset_layouts_load_from_disk() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let src = sources(&d.0, &settings);
        let fresh = layout_page(&src);
        assert_eq!(fresh.preset, "command_center");
        assert_eq!(fresh.slots[0].module, "workboard");

        let mut pick = load_layout(&d.0).pick();
        pick.preset = "custom".into();
        pick.small.swap(0, 2);
        save_pick(&d.0, &pick).unwrap();
        let reloaded = layout_page(&src);
        assert_eq!(reloaded.preset, "custom");
        let small: Vec<_> = reloaded
            .slots
            .iter()
            .filter(|s| s.size == "small")
            .map(|s| s.module.as_str())
            .collect();
        assert_eq!(
            small,
            vec!["automations", "recent_chats", "objectives", "up_next"]
        );

        let defaults = super::super::catalog(&d.0)
            .presets
            .into_iter()
            .find(|p| p.id == "command_center")
            .unwrap();
        save_pick(&d.0, &defaults.pick).unwrap();
        assert_eq!(layout_page(&src).preset, "command_center");
        assert_eq!(load_layout(&d.0).large, "workboard");

        let old = HomeLayout::preset(HomePreset::MissionControl);
        fs::write(
            d.0.join(HOME_LAYOUT_FILE),
            serde_json::to_string(&old).unwrap(),
        )
        .unwrap();
        let kept = layout_page(&src);
        assert_eq!(kept.preset, "mission_control");
        assert_eq!(kept.slots[0].module, "objectives");
    }

    #[test]
    fn command_center_decisions_list_chat_questions_until_answered() {
        let d = Dir::new();
        let settings = crate::settings::ShellSettings::default();
        let src = sources(&d.0, &settings);
        crate::inbox::note(
            "command-center-chat",
            &crate::agent::UiEvent::Elicit {
                id: "command-center-question".into(),
                server: "Question".into(),
                message: "Which folder should I use?".into(),
                mode: "form".into(),
                url: String::new(),
                field_name: None,
                field_title: String::new(),
                secret: false,
                options: Vec::new(),
                chips: Vec::new(),
            },
        );
        let page = layout_page(&src);
        let decisions = view_of(&page, "medium-1");
        assert!(decisions.rows.iter().any(|r| {
            r.label == "Which folder should I use?"
                && r.value == "Question"
                && r.tap
                    == Some(TileAction::OpenChat {
                        id: "command-center-chat".into(),
                    })
        }));
        crate::inbox::answered("command-center-chat", "command-center-question");
        let after = layout_page(&src);
        assert!(!view_of(&after, "medium-1")
            .rows
            .iter()
            .any(|r| r.label == "Which folder should I use?"));
    }
}
