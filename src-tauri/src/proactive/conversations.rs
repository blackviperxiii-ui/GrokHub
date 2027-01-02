//! Proactive chats: Nyx opens a conversation when the user is available, and
//! the user can open it or dismiss it.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use nyx_core::proactive::outreach::{self, Context, Dial, Outreach, Presence, State};
use nyx_core::proactive::{Candidate, CandidateSource};
use nyx_core::pulse::{PingAsk, PingGate};
use nyx_core::scheduler_lease::{read_lease, shell_may_fire};
use nyx_core::{CardReaction, UpdateStatus};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use super::{hx, is_quiet, mind_key, Mind, FIRST_LOOK};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
pub(crate) const EVENT: &str = "proactive-conversations";

/// One read-change-write at a time. Toast reservations take their own lock inside it.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A missing file is the default. An unreadable one stops outreach, so a
/// damaged file never resets the daily limits.
pub(crate) fn load(dir: &Path) -> Result<State, String> {
    match std::fs::read(dir.join(outreach::FILE_NAME)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn save(dir: &Path, state: &State) -> Result<(), String> {
    let raw = serde_json::to_string(state).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&dir.join(outreach::FILE_NAME), &raw)
}

fn halted(dir: &Path) -> bool {
    nyx_core::desktop_mcp::read_halt_stamp_in(dir)
        .is_some_and(|at| at > nyx_desktop::process_started_ms())
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim()) || nyx_core::ideas::same_topic(a, b)
}

fn live_home_and_chip_texts(dir: &Path) -> Vec<String> {
    let mut texts = Vec::new();
    if let Some(snap) = crate::home_center::read_snapshot(dir) {
        for item in snap.payload.needs_attention.items {
            if !item.title.trim().is_empty() {
                texts.push(item.title);
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("shell_follow_ups.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(map) = val.as_object() {
                for entry in map.values() {
                    if let Some(chips) = entry.get("chips").and_then(|c| c.as_array()) {
                        for chip in chips {
                            for field in ["label", "value"] {
                                if let Some(s) = chip.get(field).and_then(|v| v.as_str()) {
                                    if !s.trim().is_empty() {
                                        texts.push(s.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    texts
}

fn propagate_dismissal(dir: &Path, items: &[(String, String)], now: u64) {
    if items.is_empty() {
        return;
    }
    for (title, text) in items {
        crate::pulse_digests::record_surface_dismissed(dir, title, Some(text), now);
        let _ = nyx_core::anticipation::update_store(dir, |store| {
            let matching_keys: Vec<String> = store
                .loops
                .iter()
                .filter(|l| nyx_core::surface_dedup::matches_text(l.display_text(), title))
                .map(|l| l.key.clone())
                .collect();
            for key in matching_keys {
                nyx_core::anticipation::dismiss_at(store, &format!("anticipate:loop:{key}"), now);
            }
            Ok(())
        });
    }
}

/// Drop still-pending proactive outreach entries matching `text`.
pub(crate) fn cancel_pending_for_topic(dir: &Path, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() || !dir.join(outreach::FILE_NAME).exists() {
        return;
    }
    let _lock = lock();
    let Ok(mut state) = load(dir) else {
        return;
    };
    let before = state.pending.len();
    state.pending.retain(|p| {
        !nyx_core::surface_dedup::matches_text(&p.title, trimmed)
            && !nyx_core::surface_dedup::matches_text(&p.text, trimmed)
    });
    if state.pending.len() != before {
        if let Err(e) = save(dir, &state) {
            eprintln!("proactive conversations: {e}");
        }
    }
}

/// Read every source without changing Objectives or Pulse.
fn collect(dir: &Path, now: u64) -> Result<Vec<Candidate>, String> {
    let cards = crate::pulse::cards(dir)?;
    let work = super::work_items(dir);
    let health: Vec<nyx_core::AutomationAlert> = crate::automations::load(dir)
        .unwrap_or_default()
        .iter()
        .filter(|a| a.enabled)
        .filter_map(nyx_core::automation_alert)
        .collect();
    let watch = super::pro::Watch {
        cards: &[],
        work: &work,
        automation_health: &health,
        failed: &[],
        needs: &[],
    };
    let mut out =
        super::pro::ProactiveEngine::new(std::sync::Arc::new(move || now)).gather(&watch, &[], &[]);
    if !nyx_core::learn::store::paused(dir) && !nyx_core::learn::hub::paused() {
        let work_keys: std::collections::HashSet<String> = work
            .iter()
            .map(|w| nyx_core::text_quality::dedup_key(&w.title))
            .collect();
        out.extend(nyx_core::anticipation::conversation_candidates_excluding(
            &nyx_core::anticipation::load(dir),
            now,
            &work_keys,
        ));
    }
    for (text, due) in nyx_agent::temporal_memory::due_followups_with_due(dir, now) {
        if !matches!(
            nyx_core::text_quality::evaluate(
                nyx_core::text_quality::Surface::ProactiveOutreach,
                &text,
            ),
            nyx_core::text_quality::QualityVerdict::Accept { .. }
        ) {
            continue;
        }
        let text = outreach::line(&text, 240);
        let topic = {
            let t = nyx_core::text_quality::concise_title(&text, 60);
            if t.is_empty() {
                text.clone()
            } else {
                t
            }
        };
        let mut c = Candidate::soft(
            CandidateSource::Anticipation,
            &text,
            &topic,
            0.8,
            0.9,
            "A follow-up you saved is due.",
        );
        // An undated follow-up stays undated: a made-up time would read as
        // newly due on every look.
        c.due_at = due;
        c.ask = None;
        out.push(c);
    }
    let granted = hx::ConsentLedger::load(dir).proactive_scopes();
    let mut excluded: Vec<String> = Vec::new();
    for card in &cards {
        let Some(meta) = &card.pulse.proactive else {
            continue;
        };
        if card.status == UpdateStatus::Dismissed
            || card.reaction == Some(CardReaction::Down)
            || card.pulse.snoozed_until > now
        {
            excluded.push(meta.topic.clone());
            continue;
        }
        if card.held
            || card.built
            || meta.hard
            || card.expires_at.is_some_and(|at| at <= now)
            || now.saturating_sub(card.created_at) >= 3 * DAY_MS
        {
            continue;
        }
        let source = meta.source.unwrap_or(CandidateSource::Pulse);
        if source
            .consent_scope()
            .is_some_and(|scope| !granted.contains(&scope))
        {
            continue;
        }
        let action = card.prompt.as_deref().unwrap_or(&card.title);
        let mut c = Candidate::soft(
            source,
            action,
            &meta.topic,
            f64::from(meta.help) / 1000.0,
            1.0,
            card.why.as_deref().unwrap_or(""),
        );
        if card.title.trim_end().ends_with('?') {
            c.ask = Some(card.title.clone());
        }
        out.push(c);
    }
    let budget = super::load_budget(dir);
    let mind = Mind::read(dir);
    let dedup = nyx_core::surface_dedup::SurfaceDedupLedger::load(
        &dir.join(nyx_core::surface_dedup::FILE_NAME),
    );
    let higher_surface_texts = live_home_and_chip_texts(dir);
    out.retain(|c| {
        outreach::safe(c)
            && !budget.muted(&c.topic, now)
            && !mind.never(&mind_key(&c.topic))
            && !excluded.iter().any(|t| same(t, &c.topic))
            && !dedup.is_blocked_for(nyx_core::surface_dedup::SURFACE_PROACTIVE, &c.topic, now)
            && !dedup.is_blocked_for(nyx_core::surface_dedup::SURFACE_PROACTIVE, &c.action, now)
            && !higher_surface_texts.iter().any(|t| {
                nyx_core::surface_dedup::matches_text(t, &c.topic)
                    || nyx_core::surface_dedup::matches_text(t, &c.action)
            })
    });
    Ok(nyx_core::reactions::load(&dir.join(nyx_core::reactions::FILE_NAME)).weigh(out))
}

/// A reply is engagement; deleting an unanswered proactive chat is a dismissal.
/// Old unanswered banners expire without counting as either. Returns any
/// `(title, text)` pairs dismissed so the caller can propagate after unlocking.
fn reconcile(state: &mut State, now: u64) -> Vec<(String, String)> {
    let mut dismissed = Vec::new();
    let pending = state.pending.clone();
    for p in pending {
        let id = p.conversation_id.as_str();
        let exists = nyx_agent::session_file(id).is_ok_and(|path| path.is_file());
        if !exists {
            if p.delivered {
                if state.dismiss(id, now) {
                    dismissed.push((p.title.clone(), p.text.clone()));
                }
            } else {
                state.take(id);
            }
            continue;
        }
        if let Ok(info) = nyx_agent::load_session(id) {
            if nyx_agent::user_lines(&info)
                .iter()
                .any(|l| l.kind == nyx_agent::UserKind::Ask)
            {
                state.engage(id);
                continue;
            }
        }
        if now.saturating_sub(p.created_ms) >= DAY_MS {
            state.take(id);
        }
    }
    dismissed
}

struct Moment {
    now: u64,
    offset: i32,
}

fn context<'a>(
    dir: &Path,
    pid: u32,
    m: &Moment,
    day: &'a str,
    chat_busy: bool,
    presence: Presence,
) -> Context<'a> {
    let clock = crate::scheduler::local_clock(m.now, m.offset);
    let behavior = crate::settings::load(dir).behavior;
    let rhythm = nyx_core::rhythm::load(&dir.join(nyx_core::rhythm::FILE_NAME));
    Context {
        now_ms: m.now,
        day,
        quiet: is_quiet(&behavior, clock.hour, clock.minute),
        blocked: chat_busy || halted(dir) || !shell_may_fire(read_lease(dir).as_ref(), pid, m.now),
        presence,
        away_hour: rhythm.usually_away(clock.hour),
        toasts_sent: PingGate::load(dir).sent_on(day),
    }
}

/// One check. Returns the chat it opened, if any.
fn tick(
    dir: &Path,
    pid: u32,
    m: Moment,
    chat_busy: &dyn Fn() -> bool,
    presence: &dyn Fn() -> Presence,
) -> Result<Option<Outreach>, String> {
    let mut guard = lock();
    let _config = nyx_agent::perm::ConfigGuard::set(dir);
    let mut state = load(dir)?;
    let before = state.clone();
    let dismissed = reconcile(&mut state, m.now);
    if state != before {
        save(dir, &state)?;
    }
    if !dismissed.is_empty() {
        drop(guard);
        propagate_dismissal(dir, &dismissed, m.now);
        guard = lock();
        state = load(dir)?;
    }
    if state.dial == Dial::Off {
        return Ok(None);
    }
    let day = crate::nudges::local_day(m.now, m.offset);
    let cx = context(dir, pid, &m, &day, chat_busy(), presence());
    if state.hold(&cx).is_some() {
        return Ok(None);
    }
    let candidates = collect(dir, m.now)?;
    // The user may have started a game or a chat while the sources were read.
    let fresh = context(dir, pid, &m, &day, chat_busy(), presence());
    let previous = state.clone();
    let Some(mut out) = state.start(candidates, &fresh) else {
        return Ok(None);
    };
    save(dir, &state)?;
    let reserved = if out.notify {
        crate::os_extras::reserve_proactive_toast(dir, &day)
    } else {
        false
    };
    out.notify = reserved;
    let settings = crate::settings::load(dir);
    let created = nyx_agent::ensure_background_chat(
        &out.conversation_id,
        &settings.workspace,
        "",
        &out.title,
    )
    .and_then(|()| {
        match nyx_agent::record_background_result(
            &out.conversation_id,
            "proactive-conversation",
            &out.message(),
        )? {
            nyx_agent::BackgroundSave::Saved | nyx_agent::BackgroundSave::AlreadySaved => Ok(()),
            nyx_agent::BackgroundSave::ChatDeleted => Err("This chat was deleted.".to_string()),
        }
    });
    if let Err(e) = created {
        let _ = nyx_agent::delete_session(&out.conversation_id);
        if reserved {
            crate::os_extras::refund_proactive_toast(dir, &day);
        }
        save(dir, &previous)?;
        return Err(e);
    }
    out.delivered = true;
    if let Some(p) = state
        .pending
        .iter_mut()
        .find(|p| p.conversation_id == out.conversation_id)
    {
        *p = out.clone();
    }
    save(dir, &state)?;
    let dedup_path = dir.join(nyx_core::surface_dedup::FILE_NAME);
    let mut dedup = nyx_core::surface_dedup::SurfaceDedupLedger::load(&dedup_path);
    dedup.note_live(
        nyx_core::surface_dedup::SURFACE_PROACTIVE,
        &out.title,
        m.now,
        nyx_core::surface_dedup::DEFAULT_LIVE_TTL_MS,
    );
    let _ = dedup.save(&dedup_path);
    drop(guard);
    Ok(Some(out))
}

pub(crate) fn start(app: AppHandle, chat_busy: fn(&AppHandle) -> bool) {
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_LOOK);
        loop {
            if let Some(offset) = crate::scheduler::utc_offset() {
                let dir = tauri::Manager::state::<crate::ShellState>(&app)
                    .config_dir
                    .clone();
                let result = tick(
                    &dir,
                    std::process::id(),
                    Moment {
                        now: nyx_core::now_ms(),
                        offset,
                    },
                    &|| chat_busy(&app),
                    &nyx_desktop::signals::outreach_presence,
                );
                match result {
                    Ok(Some(out)) => {
                        if out.notify {
                            crate::os_extras::proactive_conversation(&app, &out);
                        }
                        let _ = app.emit(EVENT, ());
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("proactive conversations: {e}"),
                }
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// Whether any proactive OS notification may go out now under the user's dial.
pub(crate) fn toasts_allowed(dir: &Path, now: u64) -> bool {
    load(dir).is_ok_and(|s| s.dial.allows_toasts() && now >= s.backoff_until)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    dial: Dial,
    pending: Vec<Outreach>,
}

fn view(dir: &Path, now: u64, offset: Option<i32>) -> Result<View, String> {
    let guard = lock();
    let _config = nyx_agent::perm::ConfigGuard::set(dir);
    let mut state = load(dir)?;
    let before = state.clone();
    let dismissed = reconcile(&mut state, now);
    if state != before {
        save(dir, &state)?;
    }
    drop(guard);
    propagate_dismissal(dir, &dismissed, now);
    if !state.dial.allows_toasts() || state.pending.is_empty() {
        return Ok(View {
            dial: state.dial,
            pending: Vec::new(),
        });
    }
    let hidden = match offset {
        Some(offset) => {
            let clock = crate::scheduler::local_clock(now, offset);
            is_quiet(
                &crate::settings::load(dir).behavior,
                clock.hour,
                clock.minute,
            ) || halted(dir)
                || nyx_desktop::signals::outreach_presence().busy
        }
        None => true,
    };
    let pending = if hidden {
        Vec::new()
    } else {
        state
            .pending
            .into_iter()
            .filter(|p| p.delivered && p.notify)
            .collect()
    };
    Ok(View {
        dial: state.dial,
        pending,
    })
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Open,
    Dismiss,
}

fn act(dir: &Path, id: &str, action: Action, now: u64) -> Result<(), String> {
    let guard = lock();
    let mut state = load(dir)?;
    let mut dismissed = Vec::new();
    let changed = match action {
        Action::Open => state.engage(id),
        Action::Dismiss => {
            let meta = state
                .pending
                .iter()
                .find(|p| p.conversation_id == id)
                .map(|p| (p.title.clone(), p.text.clone()));
            let ok = state.dismiss(id, now);
            if ok {
                if let Some(m) = meta {
                    dismissed.push(m);
                }
            }
            ok
        }
    };
    if changed {
        save(dir, &state)?;
    }
    drop(guard);
    propagate_dismissal(dir, &dismissed, now);
    Ok(())
}

fn set_dial(dir: &Path, dial: Dial) -> Result<(), String> {
    let _lock = lock();
    let mut state = load(dir)?;
    state.dial = dial;
    save(dir, &state)
}

/// Remove the saved copy of a deleted chat's opener right away.
pub(crate) fn chats_deleted(dir: &Path, ids: &[String]) {
    if !ids.iter().any(|id| id.starts_with("shell-proactive-")) {
        return;
    }
    let guard = lock();
    let Ok(mut state) = load(dir) else {
        return;
    };
    let before = state.clone();
    let now = nyx_core::now_ms();
    let mut dismissed = Vec::new();
    for id in ids {
        if let Some(meta) = state
            .pending
            .iter()
            .find(|p| &p.conversation_id == id)
            .map(|p| (p.delivered, p.title.clone(), p.text.clone()))
        {
            if meta.0 {
                if state.dismiss(id, now) {
                    dismissed.push((meta.1, meta.2));
                }
            } else {
                state.take(id);
            }
        }
    }
    if state != before {
        if let Err(e) = save(dir, &state) {
            eprintln!("proactive conversations: {e}");
        }
    }
    drop(guard);
    propagate_dismissal(dir, &dismissed, now);
}

/// Wipe removes the copies of conversation starters kept for the banner,
/// keeping the dial and the daily limits.
pub(crate) fn clear_pending(dir: &Path) -> Result<(), String> {
    let _lock = lock();
    if !dir.join(outreach::FILE_NAME).exists() {
        return Ok(());
    }
    let mut state = load(dir)?;
    state.pending.clear();
    save(dir, &state)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn proactive_conversations(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<View, String> {
    let dir = state.config_dir.clone();
    blocking(move || view(&dir, nyx_core::now_ms(), crate::scheduler::utc_offset())).await
}

#[tauri::command]
pub(crate) async fn proactive_conversations_dial(
    state: tauri::State<'_, crate::ShellState>,
    dial: Option<Dial>,
) -> Result<Dial, String> {
    let dir = state.config_dir.clone();
    blocking(move || {
        if let Some(dial) = dial {
            set_dial(&dir, dial)?;
        }
        Ok(load(&dir)?.dial)
    })
    .await
}

#[tauri::command]
pub(crate) async fn proactive_conversations_action(
    app: AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    id: String,
    action: Action,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    blocking(move || act(&dir, &id, action, nyx_core::now_ms())).await?;
    let _ = app.emit(EVENT, ());
    Ok(())
}

/// The question every proactive toast asks of the shared daily count.
pub(crate) fn ping_ask(day: &str) -> PingAsk<'_> {
    PingAsk {
        time_sensitive: true,
        game_running: false,
        quiet_hours: false,
        day,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::PathBuf;

    const NOW: u64 = 1_800_000_000_000;
    const HOUR: u64 = 60 * 60 * 1000;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "grokhub-conversations-{name}-{}-{}",
                std::process::id(),
                nyx_core::new_token()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn add_loop(dir: &Path, summary: &str) {
        let mut store = nyx_core::anticipation::load(dir);
        store.loops.push(nyx_core::anticipation::OpenLoop {
            key: summary.to_string(),
            summary: summary.to_string(),
            status: nyx_core::anticipation::LoopStatus::Open,
            opened_ms: NOW,
            closed_ms: None,
            expires_ms: NOW + 10 * DAY_MS,
            time_bound: true,
            ..Default::default()
        });
        nyx_core::anticipation::save(dir, &store).unwrap();
    }

    fn idle() -> Presence {
        Presence {
            idle_secs: Some(120),
            ..Presence::default()
        }
    }

    fn run(dir: &Path, now: u64, presence: Presence) -> Result<Option<Outreach>, String> {
        tick(dir, 4242, Moment { now, offset: 0 }, &|| false, &|| {
            presence
        })
    }

    fn quiet(dir: &Path, start: &str, end: &str) {
        let mut s = crate::settings::load(dir);
        s.behavior.quiet_start = start.into();
        s.behavior.quiet_end = end.into();
        crate::settings::save(dir, &s).unwrap();
    }

    #[test]
    fn an_open_loop_starts_one_saved_chat_when_the_user_is_available() {
        let dir = Dir::new("start");
        let d = &dir.0;
        add_loop(d, "Plan the garden");
        let busy = Presence {
            busy: true,
            ..idle()
        };
        assert_eq!(run(d, NOW, busy).unwrap(), None);
        quiet(d, "07:00", "09:00");
        assert_eq!(run(d, NOW, idle()).unwrap(), None);
        quiet(d, "", "");
        set_dial(d, Dial::Off).unwrap();
        assert_eq!(run(d, NOW, idle()).unwrap(), None);
        assert!(crate::history::list(d).is_empty());

        set_dial(d, Dial::Balanced).unwrap();
        let out = run(d, NOW, idle()).unwrap().expect("a conversation");
        assert_eq!(out.title, "Plan the garden");
        assert!(out.notify);
        let _config = nyx_agent::perm::ConfigGuard::set(d);
        let info = nyx_agent::load_session(&out.conversation_id).unwrap();
        assert_eq!(
            nyx_agent::message_pairs(&info),
            vec![(
                "assistant".to_string(),
                "Should we plan the garden?\n\nWhy I'm reaching out: an earlier conversation. We left this unfinished.".to_string()
            )]
        );
        let rows = crate::history::list(d);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, out.conversation_id);
        assert_eq!(PingGate::load(d).sent_on("2027-01-15"), 1);

        quiet(d, "07:00", "09:00");
        assert_eq!(view(d, NOW, Some(0)).unwrap().pending, Vec::new());
        quiet(d, "", "");
        assert_eq!(run(d, NOW + 4 * HOUR, idle()).unwrap(), None);
    }

    #[test]
    fn an_undated_follow_up_opens_one_chat() {
        let dir = Dir::new("undated");
        let d = &dir.0;
        hx::use_key_store_for(d, std::sync::Arc::new(hx::MemoryKeyStore::new()));
        let vault = hx::LearnedVault::new(d);
        let text = "Send the quarterly budget report to the finance team before Friday";
        nyx_core::temporal_memory::Store::at(d)
            .with_sealer(&vault)
            .add_followup(text, None, &[], None, NOW as i64)
            .unwrap();
        let out = run(d, NOW, idle()).unwrap().expect("a conversation");
        assert!(out.text.contains("quarterly budget report"), "{}", out.text);
        assert_eq!(run(d, NOW + 5 * HOUR, idle()).unwrap(), None);
        assert_eq!(crate::history::list(d).len(), 1);
    }

    #[test]
    fn a_game_starting_during_collection_prevents_delivery() {
        let dir = Dir::new("race");
        let d = &dir.0;
        add_loop(d, "Plan the garden");
        let reads = Cell::new(0);
        let out = tick(
            d,
            4242,
            Moment {
                now: NOW,
                offset: 0,
            },
            &|| false,
            &|| {
                reads.set(reads.get() + 1);
                Presence {
                    busy: reads.get() > 1,
                    ..idle()
                }
            },
        )
        .unwrap();
        assert_eq!(out, None);
        assert!(crate::history::list(d).is_empty());
        assert_eq!(PingGate::load(d).sent_on("2027-01-15"), 0);
    }

    #[test]
    fn dismissal_and_deletion_back_off_and_opening_resets_it() {
        let dir = Dir::new("dismiss");
        let d = &dir.0;
        add_loop(d, "Plan the garden");
        let first = run(d, NOW, idle()).unwrap().unwrap();
        act(d, &first.conversation_id, Action::Dismiss, NOW).unwrap();
        assert_eq!(load(d).unwrap().backoff_until, NOW + 2 * HOUR);
        assert!(!toasts_allowed(d, NOW + HOUR));

        add_loop(d, "Repair bicycle");
        assert_eq!(run(d, NOW + HOUR, idle()).unwrap(), None);
        let second = run(d, NOW + 4 * HOUR, idle()).unwrap().unwrap();
        assert_eq!(second.title, "Repair bicycle");
        let before_delete = nyx_core::now_ms();
        crate::chat_tabs::soft_delete_tab(d, &second.conversation_id, before_delete).unwrap();
        let after_delete = nyx_core::now_ms();
        let state = load(d).unwrap();
        assert_eq!(state.dismissals, 2);
        assert!((before_delete + 4 * HOUR..=after_delete + 4 * HOUR).contains(&state.backoff_until));
        assert!(state.pending.is_empty());

        add_loop(d, "Write music");
        let next_day = NOW + DAY_MS;
        let third = run(d, next_day, idle()).unwrap().unwrap();
        assert_eq!(third.title, "Write music");
        act(d, &third.conversation_id, Action::Open, next_day).unwrap();
        let state = load(d).unwrap();
        assert_eq!((state.dismissals, state.backoff_until), (0, 0));
    }

    #[test]
    fn shared_notification_cap_and_digest_keep_chats_silent() {
        let dir = Dir::new("cap");
        let d = &dir.0;
        set_dial(d, Dial::Proactive).unwrap();
        assert!(crate::os_extras::reserve_proactive_toast(d, "2027-01-15"));
        assert!(crate::os_extras::reserve_proactive_toast(d, "2027-01-15"));
        assert!(!crate::os_extras::reserve_proactive_toast(d, "2027-01-15"));
        add_loop(d, "Plan the garden");
        let out = run(d, NOW, idle()).unwrap().unwrap();
        assert!(!out.notify);
        assert_eq!(PingGate::load(d).sent_on("2027-01-15"), 2);
        assert_eq!(view(d, NOW, Some(0)).unwrap().pending, Vec::new());

        set_dial(d, Dial::DigestOnly).unwrap();
        add_loop(d, "Repair bicycle");
        let digest = run(d, NOW + DAY_MS, idle()).unwrap().unwrap();
        assert_eq!(digest.title, "Daily check-in");
        assert!(!digest.notify);
        assert_eq!(PingGate::load(d).sent_on("2027-01-16"), 0);
        assert!(!toasts_allowed(d, NOW + DAY_MS));
    }

    #[test]
    fn damaged_state_stops_outreach() {
        let dir = Dir::new("damaged");
        let d = &dir.0;
        add_loop(d, "Plan the garden");
        std::fs::write(d.join(outreach::FILE_NAME), "broken").unwrap();
        assert!(run(d, NOW, idle()).is_err());
        assert!(crate::history::list(d).is_empty());
        assert!(!toasts_allowed(d, NOW));
    }

    #[test]
    fn sensitive_and_non_time_sensitive_loops_never_create_chat_or_toast() {
        let dir = Dir::new("privacy");
        let d = &dir.0;
        set_dial(d, Dial::Balanced).unwrap();
        add_loop(d, "Follow up on feeling overwhelmed after therapy");
        add_loop(d, "Email alice@example.com about deploy");
        add_loop(d, "Job hunting while employer builds a case to fire them");
        add_loop(
            d,
            "Waiting on Grok usage to reset before getting more done.",
        );
        let mut store = nyx_core::anticipation::load(d);
        store.loops.push(nyx_core::anticipation::OpenLoop {
            key: "not-due".into(),
            summary: "Plan the garden layout".into(),
            status: nyx_core::anticipation::LoopStatus::Open,
            opened_ms: NOW,
            expires_ms: NOW + DAY_MS,
            time_bound: false,
            ..Default::default()
        });
        nyx_core::anticipation::save(d, &store).unwrap();

        assert_eq!(run(d, NOW, idle()).unwrap(), None);
        assert!(crate::history::list(d).is_empty());
        assert_eq!(PingGate::load(d).sent_on("2027-01-15"), 0);
    }

    #[test]
    fn home_and_chips_suppress_proactive_and_dismiss_cancels_pending() {
        let dir = Dir::new("dedup");
        let d = &dir.0;
        set_dial(d, Dial::Balanced).unwrap();
        add_loop(d, "Review PR #3555 camera reconnect fixes");

        // Topic live on Home surface suppresses proactive chat & toast.
        let dedup_path = d.join(nyx_core::surface_dedup::FILE_NAME);
        let mut dedup = nyx_core::surface_dedup::SurfaceDedupLedger::default();
        dedup.note_live(
            nyx_core::surface_dedup::SURFACE_HOME,
            "Review PR #3555 camera reconnect fixes",
            NOW,
            nyx_core::surface_dedup::DEFAULT_LIVE_TTL_MS,
        );
        dedup.save(&dedup_path).unwrap();
        assert_eq!(run(d, NOW, idle()).unwrap(), None);

        // Topic live in shell_follow_ups.json chips also suppresses proactive chat.
        std::fs::remove_file(&dedup_path).unwrap();
        let chips_json = serde_json::json!({
            "chat-1": {
                "chips": [{ "label": "Review PR #3555 camera reconnect fixes", "value": "review pr 3555 camera reconnect fixes" }]
            }
        });
        std::fs::write(d.join("shell_follow_ups.json"), chips_json.to_string()).unwrap();
        assert_eq!(run(d, NOW, idle()).unwrap(), None);

        // Clear chips; now proactive chat delivers once.
        std::fs::remove_file(d.join("shell_follow_ups.json")).unwrap();
        let out = run(d, NOW, idle()).unwrap().expect("proactive delivered");
        assert!(!load(d).unwrap().pending.is_empty());

        // Dismissing on another surface cancels still-pending outreach and suppresses elsewhere.
        crate::pulse_digests::record_surface_dismissed(
            d,
            "Review PR #3555 camera reconnect fixes",
            None,
            NOW + 100,
        );
        assert!(load(d).unwrap().pending.is_empty());
        let after_dedup = nyx_core::surface_dedup::SurfaceDedupLedger::load(&dedup_path);
        assert!(after_dedup.is_dismissed("Review PR #3555 camera reconnect fixes", NOW + 200));

        // Dismissing a proactive outreach also closes the open loop and writes surface-dedup.
        add_loop(d, "Ship beta release Friday");
        let second = run(d, NOW + 4 * HOUR, idle()).unwrap().expect("second");
        act(d, &second.conversation_id, Action::Dismiss, NOW + 4 * HOUR).unwrap();
        let loops = nyx_core::anticipation::load(d);
        let closed = loops
            .loops
            .iter()
            .find(|l| l.summary.contains("Ship beta release Friday"))
            .unwrap();
        assert_eq!(closed.status, nyx_core::anticipation::LoopStatus::Closed);
        let _ = out;
    }
}
