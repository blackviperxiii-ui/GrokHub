//! Desktop basics: one running copy, the window's place and size, the summon
//! hotkey, notifications you can act on, and start at login. All of it runs
//! from Rust through the official plugins; the page only flips the switches,
//! so the window's capability file grants no plugin command.
//!
//! A notification never breaks chat: with no notification server (or no
//! session bus on Linux) the plugin drops it and the turn carries on.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use nyx_agent::PermAnswer;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Wry};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_global_shortcut::{GlobalShortcutExt as _, ShortcutState};
use tauri_plugin_notification::{Action, ActionPerformed, ActionType, NotificationExt as _};
use tauri_plugin_window_state::StateFlags;

use crate::agent::UiEvent;
use crate::print_lab::notice::{PrintNotice, PRINT_NOTICE_EVENT};
use crate::settings::ShellSettings;
use crate::{
    capabilities, change_settings, off_main, off_main_in_turn, save_and_view, settings, ChatEvent,
    SettingsView, ShellState, CHAT_EVENT,
};

/// Shows the window from anywhere. The egui cabin holds Super+G and
/// Super+Shift+Esc, so this one stays clear of both.
pub const SUMMON_HOTKEY: &str = "CommandOrControl+Shift+Space";

/// The argument a start at login passes, so that launch can stay in the tray.
pub const AUTOSTART_ARG: &str = "--autostart";

/// The action type of a notification that asks for an OK.
const ASK_ACTIONS: &str = "permission";
const DENY: &str = "deny";
const OPEN: &str = "open";

/// How much of a step's detail a notification shows; the card has the rest.
const DETAIL_CHARS: usize = 120;

/// What a click on one of the shell's notifications does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clicked {
    /// Deny the step the notification asks about.
    Deny,
    /// Bring the window up; the card there has every answer.
    Open,
}

impl Clicked {
    /// The answer this click gives the waiting step. Allow and Always are
    /// never answered from a notification, only on the full card.
    pub fn answer(self) -> Option<PermAnswer> {
        match self {
            Self::Deny => Some(PermAnswer::Deny),
            Self::Open => None,
        }
    }
}

/// The click a notification reports: Deny or Open, or `tap` on its body,
/// which opens the window. Anything else, an `allow` or `always` included,
/// does nothing.
pub fn parse_action(id: &str) -> Option<Clicked> {
    match id {
        DENY => Some(Clicked::Deny),
        OPEN | "tap" => Some(Clicked::Open),
        _ => None,
    }
}

/// A notification goes out only while it is switched on and the window is
/// not the one in front.
#[cfg(test)]
pub fn should_notify(focused: bool, enabled: bool) -> bool {
    enabled && !focused
}

/// With the game companion's ping on, it goes out only when the
/// notifications are on and allowed, the window is not the one in front, and
/// it isn't quiet hours. "Only important" doesn't hold it back: the ping is
/// its own opt-in.
#[cfg(test)]
pub fn companion_ping_ok(enabled: bool, focused: bool, quiet: bool) -> bool {
    should_notify(focused, enabled) && !quiet
}

/// The page's event for the bell: a game companion ping went out.
pub const GAME_NOTICE_EVENT: &str = "game-companion-notice";

/// The page's event for a clicked notification: go to its target.
pub const NAVIGATE_EVENT: &str = "notice://navigate";

/// Where a click on a notification lands. The page reads `kind` the way it
/// reads a bell entry's button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DeepLink {
    /// One chat.
    Chat {
        id: String,
    },
    /// Print Lab, at this printer when it is named.
    PrintLab {
        printer: String,
    },
    Automations,
    Workboard,
    Pulse,
    /// Connectors → Phone and chat apps.
    Channels,
}

/// Delivery urgency tier for desktop notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationTier {
    /// Safety and waiting steps: a failing print, an OK to give. Goes out in
    /// quiet hours and mid-game.
    Critical,
    /// Bypass "Only important", but wait out quiet hours and a running game:
    /// completed replies, blocked cards.
    Urgent,
    /// Standard completion notices suppressed under "Only important", in
    /// quiet hours and mid-game.
    Standard,
    /// Low-noise background notices obeying quiet hours and game suppression.
    Quiet,
}

/// Logical desktop notification events routed through `deliver`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    PermissionAsk,
    ReplyFinished,
    AutomationFinished,
    WorkboardBlocked,
    GameLaunch,
    ProactiveReminder,
    /// A print failed, Vision Guard failure, filament runout, or stalled print.
    PrintFailure,
    /// A print finished or another non-critical Print Lab status.
    PrintStatus,
    /// Someone asked to pair on Telegram, Discord or Slack.
    ChannelPairing,
}

/// Settings category for a notification kind. App updates are UI-only today
/// (no Rust `NotificationKind`); they still honor master/DND/Quiet Hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyCategory {
    Replies,
    PrintLab,
    Automations,
    /// Shell update notices live in the page today; kept here so Rust and the
    /// UI share one category list.
    #[allow(dead_code)]
    Updates,
    Proactive,
}

/// Shared kind → category map used by Rust delivery and documented for the UI.
pub const fn notify_category(kind: NotificationKind) -> NotifyCategory {
    match kind {
        NotificationKind::PermissionAsk
        | NotificationKind::ReplyFinished
        | NotificationKind::WorkboardBlocked
        | NotificationKind::ChannelPairing => NotifyCategory::Replies,
        NotificationKind::PrintFailure | NotificationKind::PrintStatus => NotifyCategory::PrintLab,
        NotificationKind::AutomationFinished => NotifyCategory::Automations,
        NotificationKind::GameLaunch | NotificationKind::ProactiveReminder => {
            NotifyCategory::Proactive
        }
    }
}

/// Pure tier lookup table mapping each notification kind to its urgency tier.
pub const fn tier(kind: NotificationKind) -> NotificationTier {
    match kind {
        NotificationKind::PermissionAsk | NotificationKind::PrintFailure => {
            NotificationTier::Critical
        }
        NotificationKind::ReplyFinished
        | NotificationKind::WorkboardBlocked
        | NotificationKind::ChannelPairing => NotificationTier::Urgent,
        NotificationKind::AutomationFinished | NotificationKind::PrintStatus => {
            NotificationTier::Standard
        }
        NotificationKind::GameLaunch | NotificationKind::ProactiveReminder => {
            NotificationTier::Quiet
        }
    }
}

/// Inputs evaluated by the pure `decide_delivery` notification gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryInput {
    pub kind: NotificationKind,
    pub enabled: bool,
    pub notify_important: bool,
    pub focused: bool,
    pub quiet: bool,
    pub gaming: bool,
    /// Settings → General → Do Not Disturb.
    pub dnd: bool,
    pub remote_owned: bool,
    pub notify_replies: bool,
    pub notify_print_lab: bool,
    pub notify_automations: bool,
    pub notify_updates: bool,
    pub notify_proactive: bool,
    /// Settings → General: a failing print alerts in quiet hours and mid-game.
    pub critical_prints: bool,
    /// Settings → General: Print Lab alerts play the chime.
    pub chime: bool,
}

/// Pure delivery decision returned by `decide_delivery`: the channels one
/// notice goes out on. The bell and the toasts are the page's own channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryDecision {
    /// The OS notification, only while the window is not the one in front.
    pub os_toast: bool,
    /// The chime, for a Print Lab alert that may interrupt now.
    pub chime: bool,
}

fn category_on(input: DeliveryInput) -> bool {
    // Active permission requests stay interruptible even if Replies is off.
    if input.kind == NotificationKind::PermissionAsk {
        return true;
    }
    match notify_category(input.kind) {
        NotifyCategory::Replies => input.notify_replies,
        NotifyCategory::PrintLab => input.notify_print_lab,
        NotifyCategory::Automations => input.notify_automations,
        NotifyCategory::Updates => input.notify_updates,
        NotifyCategory::Proactive => input.notify_proactive,
    }
}

/// Pure notification gate deciding the OS toast and the chime.
pub fn decide_delivery(input: DeliveryInput) -> DeliveryDecision {
    if !input.enabled || input.remote_owned || !category_on(input) {
        return DeliveryDecision {
            os_toast: false,
            chime: false,
        };
    }
    let hushed = input.quiet || input.gaming || input.dnd;
    let print = matches!(
        input.kind,
        NotificationKind::PrintFailure | NotificationKind::PrintStatus
    );
    // With the bypass switched off a failing print waits like a finished reply.
    let tier = if input.kind == NotificationKind::PrintFailure && !input.critical_prints {
        NotificationTier::Urgent
    } else {
        tier(input.kind)
    };
    let allowed = match tier {
        NotificationTier::Critical => true,
        NotificationTier::Urgent => !hushed,
        NotificationTier::Standard => !input.notify_important && !hushed,
        NotificationTier::Quiet => match input.kind {
            NotificationKind::GameLaunch => !(input.quiet || input.dnd),
            _ => !hushed,
        },
    };
    DeliveryDecision {
        os_toast: allowed && !input.focused,
        chime: allowed && print && input.chime,
    }
}

static UNREAD_COUNT: AtomicUsize = AtomicUsize::new(0);
static WAKE_LISTENING: AtomicBool = AtomicBool::new(false);

/// Tray tooltip string reflecting the bell's unread count.
pub fn tray_tooltip(unread: usize) -> String {
    let product = nyx_core::brand::product_name();
    if unread == 0 {
        product.to_string()
    } else {
        format!("{product} • {unread} unread")
    }
}

/// Tray tooltip string reflecting both unread notifications and active local
/// always-on mic listening.
pub fn tray_tooltip_with_mic(unread: usize, wake_listening: bool) -> String {
    let base = tray_tooltip(unread);
    if wake_listening {
        format!("{base} • Mic listening locally")
    } else {
        base
    }
}

/// The tooltip for what the window last reported: the bell's unread count and
/// whether the local mic gate is listening.
fn current_tray_tooltip() -> String {
    tray_tooltip_with_mic(
        UNREAD_COUNT.load(Ordering::Relaxed),
        WAKE_LISTENING.load(Ordering::Relaxed),
    )
}

fn sync_tray_tooltip(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(current_tray_tooltip()));
    }
}

/// Update the tray tooltip with whether the always-on local mic gate is
/// actively listening.
pub fn sync_tray_wake(app: &AppHandle, wake_listening: bool) {
    WAKE_LISTENING.store(wake_listening, Ordering::Relaxed);
    sync_tray_tooltip(app);
}

/// The window's bell is the one count of unread notifications. It reports the
/// number here whenever it changes, so the tray tooltip always matches it.
#[tauri::command]
pub async fn set_tray_unread(app: AppHandle, count: usize) {
    UNREAD_COUNT.store(count, Ordering::Relaxed);
    sync_tray_tooltip(&app);
}

/// True when any webview window in this app currently holds focus.
pub fn app_focused(app: &AppHandle) -> bool {
    app.webview_windows()
        .values()
        .any(|window| window.is_focused().unwrap_or(false))
}

/// The classic app's tray flags. Old systemd units and scripts pass them,
/// so they start the shell the way a login start does.
pub const TRAY_ALIASES: [&str; 2] = ["--agent", "--tray"];

/// Whether this launch came from the login items (or a classic tray start).
pub fn at_login<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> bool {
    args.into_iter().any(|arg| {
        let arg = arg.as_ref();
        arg == AUTOSTART_ARG || TRAY_ALIASES.contains(&arg)
    })
}

/// A start at login stays in the tray when closing the window keeps it there.
pub fn starts_hidden<S: AsRef<str>>(
    args: impl IntoIterator<Item = S>,
    close_to_tray: bool,
) -> bool {
    close_to_tray && at_login(args)
}

/// The step a notification asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub conversation_id: String,
    pub call_id: String,
}

/// The asks whose notifications are still out, by notification id. The window
/// and a notification answer each ask through here, holding the map while
/// they send, so the two answers can't cross and the card shows what ran.
#[derive(Debug, Default)]
pub struct Pending {
    next: AtomicI32,
    asks: Mutex<HashMap<i32, Ask>>,
    /// Where each notification still out leads, oldest first.
    links: Mutex<VecDeque<(i32, DeepLink)>>,
    viewed_chat: Mutex<Option<String>>,
}

/// How many notifications keep their click target; the oldest drop.
pub const LINKS_KEPT: usize = 64;

impl Pending {
    pub fn set_viewed_chat(&self, conversation_id: Option<String>) {
        *self.viewed_chat.lock().unwrap_or_else(|e| e.into_inner()) = conversation_id;
    }

    fn viewing_reply(&self, focused: bool, conversation_id: &str) -> bool {
        let viewed = self.viewed_chat.lock().unwrap_or_else(|e| e.into_inner());
        nyx_core::work_chat::viewing_reply(focused, viewed.as_deref(), conversation_id)
    }

    fn asks(&self) -> MutexGuard<'_, HashMap<i32, Ask>> {
        self.asks.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn links(&self) -> MutexGuard<'_, VecDeque<(i32, DeepLink)>> {
        self.links.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Records where a click on notification `id` leads. Called before the
    /// notification shows, so a click can never beat its target.
    pub fn remember(&self, id: i32, link: DeepLink) {
        let mut links = self.links();
        links.retain(|(known, _)| *known != id);
        links.push_back((id, link));
        while links.len() > LINKS_KEPT {
            links.pop_front();
        }
    }

    /// Where a click on notification `id` leads. The target stays, since a
    /// notification center may report a click on the same notification again,
    /// and a clicked one is the last to drop.
    pub fn link(&self, id: i32) -> Option<DeepLink> {
        let mut links = self.links();
        let at = links.iter().position(|(known, _)| *known == id)?;
        let entry = links.remove(at)?;
        let link = entry.1.clone();
        links.push_back(entry);
        Some(link)
    }

    /// A new notification id, never 0.
    pub fn fresh_id(&self) -> i32 {
        loop {
            let id = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if id != 0 {
                return id;
            }
        }
    }

    /// Records the ask a new notification stands for; returns its id.
    pub fn add(&self, ask: Ask) -> i32 {
        let id = self.fresh_id();
        self.asks().insert(id, ask);
        id
    }

    /// The notification `id` was answered: runs `send` for its ask, once.
    /// `None` when the window answered first or the turn ended.
    pub fn answer_notification(&self, id: i32, send: impl FnOnce(&Ask)) -> Option<Ask> {
        let mut asks = self.asks();
        let ask = asks.remove(&id)?;
        send(&ask);
        Some(ask)
    }

    /// The window answered `call_id`: runs `send`, and returns the
    /// notification to take down, if one is out.
    pub fn answer_window(
        &self,
        conversation_id: &str,
        call_id: &str,
        send: impl FnOnce(),
    ) -> Option<i32> {
        let mut asks = self.asks();
        let id = asks
            .iter()
            .find(|(_, ask)| ask.conversation_id == conversation_id && ask.call_id == call_id)
            .map(|(id, _)| *id);
        if let Some(id) = id {
            asks.remove(&id);
        }
        send();
        id
    }

    /// The turn ended, so its asks were retired: the notifications to take down.
    pub fn end(&self, conversation_id: &str) -> Vec<i32> {
        let mut asks = self.asks();
        let ids: Vec<i32> = asks
            .iter()
            .filter(|(_, ask)| ask.conversation_id == conversation_id)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            asks.remove(id);
        }
        ids
    }
}

/// `text` cut to `max` characters, on one line.
fn short(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// What a window gets back from its last run. Place and size come back;
/// visibility doesn't, so a window hidden in the tray never comes back hidden;
/// and decorations don't, so the window builder alone decides whether there is
/// a system title bar (a saved one from an older build would sit over the top
/// bar's own window buttons).
fn restored_state() -> StateFlags {
    StateFlags::all() - StateFlags::VISIBLE - StateFlags::DECORATIONS
}

/// The desktop plugins, single-instance first so a second launch hands over
/// before anything else starts.
pub fn plugins(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    builder
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // loadout://skill/install deep links from a second launch.
            if crate::skill_install::handle_args(app, &args) {
                return;
            }
            // A login start while the app already runs changes nothing.
            if !at_login(&args) {
                crate::show_main(app);
            }
        }))
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(restored_state())
                .build(),
        )
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args([AUTOSTART_ARG])
                .app_name(nyx_core::brand::AUTOSTART_NAME)
                .build(),
        )
}

/// The buttons on a notification that asks for an OK: Open and Deny, never
/// Allow. Open comes first: macOS folds two actions into a menu whose button
/// reports the first one, and a stray press there should open, not deny.
fn ask_actions() -> ActionType {
    ActionType::builder(ASK_ACTIONS)
        .actions(vec![
            Action::builder(OPEN, "Open").foreground(true).build(),
            Action::builder(DENY, "Deny").destructive(true).build(),
        ])
        .build()
}

/// Wires the notification clicks and the saved hotkey. A failure here only
/// costs that feature, never the app.
pub fn setup(app: &AppHandle, loaded: &ShellSettings) {
    let notification = app.notification();
    if let Err(err) = notification.register_action_types(vec![ask_actions()]) {
        eprintln!("notifications: {err}");
    }
    let handle = app.clone();
    if let Err(err) = notification.on_action(move |performed| on_click(&handle, performed)) {
        eprintln!("notifications: {err}");
    }
    if loaded.summon_hotkey && capabilities::current().summon_hotkey {
        if let Err(err) = hotkey(app, true) {
            eprintln!("summon hotkey: {err}");
        }
    }
    migrate_autostart(app);
}

fn on_click(app: &AppHandle, performed: &ActionPerformed) {
    let Some(clicked) = parse_action(performed.action_id()) else {
        return;
    };
    let id = performed.notification().map(|shown| shown.id());
    let state = app.state::<ShellState>();
    let Some(answer) = clicked.answer() else {
        // Open, or a click on the body (`tap`): the window comes up on the
        // notification's own chat, printer or page. A target that has
        // dropped still opens the window, where the bell has the entry.
        crate::show_main(app);
        if let Some(link) = id.and_then(|id| state.notified.link(id)) {
            let _ = app.emit(NAVIGATE_EVENT, link);
        }
        return;
    };
    let Some(id) = id else {
        return;
    };
    // No step waits on a person's yes now: the click only clears the ask.
    let answered = state.notified.answer_notification(id, |ask| {
        crate::helper_asks::answered(&ask.conversation_id, &ask.call_id);
    });
    if let Some(ask) = answered {
        let _ = app.emit(
            CHAT_EVENT,
            ChatEvent::new(
                &ask.conversation_id,
                &UiEvent::Answered {
                    id: ask.call_id,
                    answer: crate::agent::answer_word(answer).to_string(),
                },
            ),
        );
    }
}

/// Shows one OS notification. No sound is named: the system's default plays,
/// and a sound file's path would make a Windows toast silent (the optional
/// chime is `crate::chime`). Windows leaks about three handles per toast
/// (tauri-plugin-notification issue #3850, still open), so toasts stay few:
/// `decide_delivery` sends one only while the window is in the background.
fn notify(app: &AppHandle, id: i32, title: &str, body: &str, ask: bool) {
    let mut note = app.notification().builder().id(id).title(title).body(body);
    if ask {
        note = note.action_type_id(ASK_ACTIONS);
    }
    if let Err(err) = note.show() {
        eprintln!("notifications: {err}");
    }
}

/// One notification on its way out.
struct Note<'a> {
    kind: NotificationKind,
    conversation_id: Option<&'a str>,
    /// Where a click on it lands.
    link: DeepLink,
    title: &'a str,
    body: &'a str,
    ask: bool,
}

/// The delivery gate's reading of this moment: focus, settings, quiet hours,
/// the gaming guard and remote session ownership.
fn gate(
    app: &AppHandle,
    kind: NotificationKind,
    conversation_id: Option<&str>,
) -> DeliveryDecision {
    let state = app.state::<ShellState>();
    let settings = crate::current(&state);
    let enabled = settings.notifications && capabilities::current().notifications;
    let remote_owned =
        conversation_id.is_some_and(|cid| app.state::<Arc<crate::remote::WebAccess>>().owns(cid));
    let quiet = quiet_now(&state.config_dir, nyx_core::now_ms());
    let gaming = nyx_desktop::game_guard::peek().gaming;
    delivery_from(
        &settings,
        kind,
        enabled,
        remote_owned,
        quiet,
        gaming,
        if kind == NotificationKind::ReplyFinished {
            conversation_id.is_some_and(|cid| {
                let main_focused = app.get_webview_window("main").is_some_and(|window| {
                    window.is_focused().unwrap_or(false)
                        && window.is_visible().unwrap_or(true)
                        && !window.is_minimized().unwrap_or(false)
                });
                state.notified.viewing_reply(main_focused, cid)
            })
        } else {
            app_focused(app)
        },
    )
}

/// Builds a `DeliveryInput` from the saved shell settings and live context.
fn delivery_from(
    settings: &ShellSettings,
    kind: NotificationKind,
    enabled: bool,
    remote_owned: bool,
    quiet: bool,
    gaming: bool,
    focused: bool,
) -> DeliveryDecision {
    decide_delivery(DeliveryInput {
        kind,
        enabled,
        notify_important: settings.notify_important,
        focused,
        quiet,
        gaming,
        dnd: settings.dnd,
        remote_owned,
        notify_replies: settings.notify_replies,
        notify_print_lab: settings.notify_print_lab,
        notify_automations: settings.notify_automations,
        notify_updates: settings.notify_updates,
        notify_proactive: settings.notify_proactive,
        critical_prints: settings.print_critical_alerts,
        chime: settings.alert_chime,
    })
}

/// Sends `note` on the channels `decision` chose. True when the OS
/// notification went out.
fn send(
    app: &AppHandle,
    decision: DeliveryDecision,
    note: &Note<'_>,
    id_fn: impl FnOnce() -> i32,
) -> bool {
    if decision.chime {
        crate::chime::play();
    }
    if !decision.os_toast {
        return false;
    }
    let id = id_fn();
    app.state::<ShellState>()
        .notified
        .remember(id, note.link.clone());
    notify(app, id, note.title, note.body, note.ask);
    true
}

/// Single desktop notification delivery gate checking focus, settings, quiet hours,
/// gaming guard, and remote session ownership.
fn deliver(app: &AppHandle, note: Note<'_>, id_fn: impl FnOnce() -> i32) -> bool {
    // Catch-up sync must not spam OS notifications or badge bursts.
    if crate::hub_join::catchup_suppressing() {
        return false;
    }
    let decision = gate(app, note.kind, note.conversation_id);
    send(app, decision, &note, id_fn)
}

/// How much of a chat's name a notification shows.
const TITLE_CHARS: usize = 60;

/// The finished-reply notification's words: the app's name and the chat's,
/// "your chat" while the chat has no name yet.
pub fn reply_finished_body(product: &str, chat_title: Option<&str>) -> String {
    let name = chat_title
        .map(|title| short(title, TITLE_CHARS))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "your chat".to_string());
    format!("{product} finished replying in {name}")
}

/// The chat a turn belongs to: a side answer (`<chat>~side-<n>`) is its chat's.
fn chat_of(conversation_id: &str) -> &str {
    conversation_id
        .split_once("~side-")
        .map_or(conversation_id, |(chat, _)| chat)
}

/// Chat's notifications: an OK to give, with Deny and Open, and a finished
/// reply. Runs for every chat event before it reaches the page.
/// A turn the person stopped (Stop or Halt) gets no "Reply finished" notice.
pub fn says_finished(stop: &str) -> bool {
    nyx_core::work_chat::reply_finished_eligible(stop, true)
}

pub fn on_chat_event(app: &AppHandle, conversation_id: &str, event: &UiEvent) {
    let state = app.state::<ShellState>();
    match event {
        UiEvent::Permission {
            id, title, action, ..
        } => {
            let product = nyx_core::brand::product_name();
            deliver(
                app,
                Note {
                    kind: NotificationKind::PermissionAsk,
                    conversation_id: Some(conversation_id),
                    link: DeepLink::Chat {
                        id: chat_of(conversation_id).to_string(),
                    },
                    title: &format!("{product} wants to run {}", short(title, DETAIL_CHARS)),
                    body: &short(action, DETAIL_CHARS),
                    ask: true,
                },
                || {
                    state.notified.add(Ask {
                        conversation_id: conversation_id.to_string(),
                        call_id: id.clone(),
                    })
                },
            );
        }
        UiEvent::Done { stop, worked, .. } => {
            let retired = state.notified.end(conversation_id);
            if !retired.is_empty() {
                let _ = app.notification().remove_active(retired);
            }
            if *worked && says_finished(stop) {
                let chat = chat_of(conversation_id);
                let decision = gate(app, NotificationKind::ReplyFinished, Some(conversation_id));
                // The chat's name is read only for a notification that shows.
                let body = if decision.os_toast {
                    let title = crate::history::saved(&state.config_dir, chat)
                        .ok()
                        .map(|saved| saved.title);
                    reply_finished_body(nyx_core::brand::product_name(), title.as_deref())
                } else {
                    String::new()
                };
                send(
                    app,
                    decision,
                    &Note {
                        kind: NotificationKind::ReplyFinished,
                        conversation_id: Some(conversation_id),
                        link: DeepLink::Chat {
                            id: chat.to_string(),
                        },
                        title: "Reply finished",
                        body: &body,
                        ask: false,
                    },
                    || state.notified.fresh_id(),
                );
            }
        }
        _ => {}
    }
}

/// The window answered an ask: its notification, if one is out, comes down.
pub fn answered_in_window(
    app: &AppHandle,
    conversation_id: &str,
    call_id: &str,
    send: impl FnOnce(),
) {
    let state = app.state::<ShellState>();
    if let Some(id) = state.notified.answer_window(conversation_id, call_id, send) {
        let _ = app.notification().remove_active(vec![id]);
    }
}

/// Someone asked to pair on a messaging channel. Urgent: DND, Quiet Hours and
/// gaming suppress it. Never Critical — it must not break through hush.
pub fn notify_channel_pairing(app: &AppHandle, title: &str, link: DeepLink) {
    deliver(
        app,
        Note {
            kind: NotificationKind::ChannelPairing,
            conversation_id: None,
            link,
            title,
            body: "Open Nyx to Pair or Ignore.",
            ask: false,
        },
        || app.state::<ShellState>().notified.fresh_id(),
    );
}

/// An automation run ended while the window was in the background: a Run
/// now, a scheduled run or a webhook run, finished or failed.
pub fn automation_finished(app: &AppHandle, name: &str, ok: bool) {
    deliver(
        app,
        Note {
            kind: NotificationKind::AutomationFinished,
            conversation_id: None,
            link: DeepLink::Automations,
            title: if ok {
                "Automation finished"
            } else {
                "Automation failed"
            },
            body: &short(name, DETAIL_CHARS),
            ask: false,
        },
        || app.state::<ShellState>().notified.fresh_id(),
    );
}

/// An auto-resume stopped for the day: the card waits for you in Blocked.
pub fn auto_resume_stopped(app: &AppHandle, text: &str) {
    deliver(
        app,
        Note {
            kind: NotificationKind::WorkboardBlocked,
            conversation_id: None,
            link: DeepLink::Workboard,
            title: "Workboard",
            body: &short(text, DETAIL_CHARS),
            ask: false,
        },
        || app.state::<ShellState>().notified.fresh_id(),
    );
}

/// A Print Lab alert: the page's bell and toasts hear it whatever the
/// window is doing, and the OS notification goes out through the same gate
/// as every other one. A failing print is Critical; the rest are Standard.
pub fn print_notice(app: &AppHandle, notice: &PrintNotice) {
    let _ = app.emit(PRINT_NOTICE_EVENT, notice);
    deliver(
        app,
        Note {
            kind: if notice.alert.is_failure() {
                NotificationKind::PrintFailure
            } else {
                NotificationKind::PrintStatus
            },
            conversation_id: None,
            link: DeepLink::PrintLab {
                printer: notice.printer.clone(),
            },
            title: &short(&notice.title, DETAIL_CHARS),
            body: &short(&notice.body, DETAIL_CHARS),
            ask: false,
        },
        || app.state::<ShellState>().notified.fresh_id(),
    );
}

/// Whether it is quiet hours now (Settings → Behavior), in local time.
fn quiet_now(config_dir: &std::path::Path, now: u64) -> bool {
    let behavior = settings::load(config_dir).behavior;
    crate::scheduler::utc_offset().is_some_and(|offset| {
        let clock = crate::scheduler::local_clock(now, offset);
        crate::proactive::is_quiet(&behavior, clock.hour, clock.minute)
    })
}

/// A game launch card went up with the ping on: one quiet notification with
/// the card's title and body, and the same line in the bell.
pub fn game_launch(app: &AppHandle, card: &nyx_core::UpdateCard) {
    let body = card.body.clone().unwrap_or_default();
    if !deliver(
        app,
        Note {
            kind: NotificationKind::GameLaunch,
            conversation_id: None,
            link: DeepLink::Pulse,
            title: &card.title,
            body: &short(&body, DETAIL_CHARS),
            ask: false,
        },
        || app.state::<ShellState>().notified.fresh_id(),
    ) {
        return;
    }
    let line = if body.is_empty() {
        card.title.clone()
    } else {
        format!("{} · {}", card.title, short(&body, DETAIL_CHARS))
    };
    let _ = app.emit(GAME_NOTICE_EVENT, line);
}

/// One read-change-write of the day's reminder count at a time.
static REMINDERS: Mutex<()> = Mutex::new(());

/// A proactive card is due within the hour (Settings → Pulse → Reminder
/// notifications): one notice, at most two a day shared with proactive
/// conversations, never mid-game or in quiet hours. The day's count lives in
/// `ping_gate.json` beside `proactive.json`, so a relaunch keeps it.
pub fn proactive_reminder(app: &AppHandle, title: &str) {
    let state = app.state::<ShellState>();
    let settings = crate::current(&state);
    let now = nyx_core::now_ms();
    if !crate::proactive::conversations::toasts_allowed(&state.config_dir, now) {
        return;
    }
    let quiet = quiet_now(&state.config_dir, now);
    let gaming = nyx_desktop::signals::outreach_presence().busy;
    let preview = delivery_from(
        &settings,
        NotificationKind::ProactiveReminder,
        settings.notifications && capabilities::current().notifications,
        false,
        quiet,
        gaming,
        app_focused(app),
    );
    if !preview.os_toast {
        return;
    }
    let day = crate::nudges::local_day(now, crate::scheduler::utc_offset().unwrap_or(0));
    let ask = nyx_core::pulse::PingAsk {
        time_sensitive: true,
        game_running: gaming,
        quiet_hours: quiet,
        day: &day,
    };
    with_reminder_slot(&state.config_dir, &ask, || {
        // The person may have started something since the first look.
        !nyx_desktop::signals::outreach_presence().busy
            && deliver(
                app,
                Note {
                    kind: NotificationKind::ProactiveReminder,
                    conversation_id: None,
                    link: DeepLink::Pulse,
                    title: "Coming up",
                    body: &short(title, DETAIL_CHARS),
                    ask: false,
                },
                || state.notified.fresh_id(),
            )
    });
}

/// Takes one of the day's reminder notifications for `send`, and gives it
/// back when nothing went out: a busy person or a held-back notification
/// must not use up the day's allowance. True when the reminder was sent.
fn with_reminder_slot(
    dir: &std::path::Path,
    ask: &nyx_core::pulse::PingAsk<'_>,
    send: impl FnOnce() -> bool,
) -> bool {
    {
        let _lock = REMINDERS.lock().unwrap_or_else(|e| e.into_inner());
        let mut gate = nyx_core::pulse::PingGate::load(dir);
        if !gate.take(ask) || gate.save(dir).is_err() {
            return false;
        }
    }
    if send() {
        return true;
    }
    refund_proactive_toast(dir, ask.day);
    false
}

/// Reserve one of the day's proactive notifications. A count that cannot be
/// saved reserves nothing.
pub(crate) fn reserve_proactive_toast(dir: &std::path::Path, day: &str) -> bool {
    let _lock = REMINDERS.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(nyx_core::pulse::PING_GATE_FILE);
    // An unreadable count must not reset the daily limit.
    if path.exists() {
        let readable = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<nyx_core::pulse::PingGate>(&raw).ok())
            .is_some();
        if !readable {
            return false;
        }
    }
    let mut gate = nyx_core::pulse::PingGate::load(dir);
    gate.take(&crate::proactive::conversations::ping_ask(day)) && gate.save(dir).is_ok()
}

pub(crate) fn refund_proactive_toast(dir: &std::path::Path, day: &str) {
    let _lock = REMINDERS.lock().unwrap_or_else(|e| e.into_inner());
    let mut gate = nyx_core::pulse::PingGate::load(dir);
    gate.refund(day);
    let _ = gate.save(dir);
}

/// Announce a proactive chat whose notification was already reserved.
pub(crate) fn proactive_conversation(
    app: &AppHandle,
    out: &nyx_core::proactive::outreach::Outreach,
) {
    let state = app.state::<ShellState>();
    let now = nyx_core::now_ms();
    let allowed = crate::proactive::conversations::toasts_allowed(&state.config_dir, now)
        && !quiet_now(&state.config_dir, now);
    let privacy_ok = !nyx_core::text_quality::contains_tier_a(&out.title)
        && !nyx_core::text_quality::contains_tier_a(&out.text)
        && nyx_core::text_quality::classify_sensitivity(&out.title)
            != nyx_core::text_quality::Sensitivity::PersonalSensitive
        && nyx_core::text_quality::classify_sensitivity(&out.text)
            != nyx_core::text_quality::Sensitivity::PersonalSensitive;
    let sent = allowed && privacy_ok && {
        let presence = nyx_desktop::signals::outreach_presence();
        !presence.busy
            && !presence.low_power
            && deliver(
                app,
                Note {
                    kind: NotificationKind::ProactiveReminder,
                    conversation_id: Some(&out.conversation_id),
                    link: DeepLink::Chat {
                        id: out.conversation_id.clone(),
                    },
                    title: &short(&out.title, DETAIL_CHARS),
                    body: &short(&out.text, DETAIL_CHARS),
                    ask: false,
                },
                || state.notified.fresh_id(),
            )
    };
    // Only an OS notification uses the daily toast allowance. The in-app
    // banner remains available when the window is focused.
    if !sent {
        let day =
            crate::nudges::local_day(out.created_ms, crate::scheduler::utc_offset().unwrap_or(0));
        refund_proactive_toast(&state.config_dir, &day);
    }
}

fn hotkey(app: &AppHandle, on: bool) -> Result<(), String> {
    let shortcuts = app.global_shortcut();
    let registered = shortcuts.is_registered(SUMMON_HOTKEY);
    match (on, registered) {
        (true, false) => shortcuts
            .on_shortcut(SUMMON_HOTKEY, |app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    crate::show_main(app);
                }
            })
            .map_err(|err| format!("Couldn't set the hotkey: {err}")),
        (false, true) => shortcuts
            .unregister(SUMMON_HOTKEY)
            .map_err(|err| format!("Couldn't clear the hotkey: {err}")),
        _ => Ok(()),
    }
}

const LEGACY_WIN_OLD_AUTOSTART_NAME: &str = "GrokHub Shell";

fn autostart_entry_owned(contents: &str) -> bool {
    let lower = contents.to_ascii_lowercase();
    lower.contains("--autostart")
        || lower.contains("grokhub-shell")
        || lower.contains("nyx-agent")
        || lower.contains("nyxagent")
        || lower.contains("loadout")
}

#[cfg(any(target_os = "linux", test))]
fn desktop_autostart_active(contents: &str) -> bool {
    let mut hidden = false;
    let mut enabled = true;
    for raw in contents.lines() {
        let line = raw.trim();
        if let Some(v) = line.strip_prefix("Hidden=") {
            hidden = v.trim().eq_ignore_ascii_case("true");
        } else if let Some(v) = line.strip_prefix("X-GNOME-Autostart-enabled=") {
            enabled = !v.trim().eq_ignore_ascii_case("false");
        }
    }
    !hidden && enabled
}

/// Migrate app-owned legacy Linux `.desktop` autostart files in `autostart_dir`.
/// Enables the new entry first, then removes only app-owned legacy entries.
/// Foreign files without an app marker are untouched.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn migrate_linux_autostart_in(
    autostart_dir: &std::path::Path,
    mut enable_new: impl FnMut() -> Result<(), String>,
) -> Result<bool, String> {
    let mut migrated = false;
    for legacy_name in [
        nyx_core::brand::LEGACY_AUTOSTART_NAME,
        LEGACY_WIN_OLD_AUTOSTART_NAME,
    ] {
        let path = autostart_dir.join(format!("{legacy_name}.desktop"));
        let Ok(contents) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !autostart_entry_owned(&contents) {
            continue;
        }
        if desktop_autostart_active(&contents) {
            enable_new()?;
            migrated = true;
        }
        let _ = std::fs::remove_file(&path);
    }
    Ok(migrated)
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn remove_legacy_linux_autostart_in(autostart_dir: &std::path::Path) {
    for legacy_name in [
        nyx_core::brand::LEGACY_AUTOSTART_NAME,
        LEGACY_WIN_OLD_AUTOSTART_NAME,
    ] {
        let path = autostart_dir.join(format!("{legacy_name}.desktop"));
        if let Ok(contents) = std::fs::read_to_string(&path) {
            if autostart_entry_owned(&contents) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_dir() -> Option<std::path::PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .map(std::path::PathBuf::from);
    if let Some(dir) = xdg {
        return Some(dir.join("autostart"));
    }
    nyx_core::paths::user_home().map(|h| h.join(".config").join("autostart"))
}

#[cfg(target_os = "macos")]
pub(crate) fn migrate_macos_autostart_in(
    launch_agents_dir: &std::path::Path,
    mut enable_new: impl FnMut() -> Result<(), String>,
) -> Result<bool, String> {
    let mut migrated = false;
    for legacy_name in [
        nyx_core::brand::LEGACY_AUTOSTART_NAME,
        LEGACY_WIN_OLD_AUTOSTART_NAME,
    ] {
        let path = launch_agents_dir.join(format!("{legacy_name}.plist"));
        let Ok(contents) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !autostart_entry_owned(&contents) {
            continue;
        }
        enable_new()?;
        let _ = std::fs::remove_file(&path);
        migrated = true;
    }
    Ok(migrated)
}

#[cfg(windows)]
fn windows_reg_run_command(args: &[&str]) -> Option<String> {
    let mut cmd = nyx_core::proc_util::command("reg");
    cmd.args(args);
    nyx_core::proc_util::output_within(&mut cmd, std::time::Duration::from_secs(2), 16 * 1024)
}

/// Extract the string data column from a `reg query <key> /v <value>` output
/// line matching `value_name`, ignoring the key header and value name column.
#[cfg(any(windows, test))]
fn windows_reg_query_value<'a>(body: &'a str, value_name: &str) -> Option<&'a str> {
    for raw in body.lines() {
        let line = raw.trim();
        let Some(prefix) = line.as_bytes().get(..value_name.len()) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case(value_name.as_bytes()) {
            continue;
        }
        let after_name = &line[value_name.len()..];
        let rest = after_name.trim_start_matches([' ', '\t']);
        if rest.len() == after_name.len() {
            continue;
        }
        let Some(ws) = rest.find([' ', '\t']) else {
            continue;
        };
        let ty = &rest[..ws];
        let data = rest[ws..].trim();
        if (ty.eq_ignore_ascii_case("REG_SZ") || ty.eq_ignore_ascii_case("REG_EXPAND_SZ"))
            && !data.is_empty()
        {
            return Some(data);
        }
    }
    None
}

#[cfg(any(windows, test))]
fn windows_autostart_entry_owned(body: &str, value_name: &str) -> bool {
    windows_reg_query_value(body, value_name).is_some_and(autostart_entry_owned)
}

#[cfg(windows)]
fn migrate_windows_autostart(enable_new: impl FnMut() -> Result<(), String>) {
    let mut enable_new = enable_new;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    for legacy_name in [
        nyx_core::brand::LEGACY_AUTOSTART_NAME,
        LEGACY_WIN_OLD_AUTOSTART_NAME,
    ] {
        let Some(body) = windows_reg_run_command(&["query", RUN_KEY, "/v", legacy_name]) else {
            continue;
        };
        if !windows_autostart_entry_owned(&body, legacy_name) {
            continue;
        }
        if enable_new().is_ok() {
            let _ = windows_reg_run_command(&["delete", RUN_KEY, "/v", legacy_name, "/f"]);
        }
    }
}

#[cfg(windows)]
fn remove_legacy_windows_autostart() {
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    for legacy_name in [
        nyx_core::brand::LEGACY_AUTOSTART_NAME,
        LEGACY_WIN_OLD_AUTOSTART_NAME,
    ] {
        let Some(body) = windows_reg_run_command(&["query", RUN_KEY, "/v", legacy_name]) else {
            continue;
        };
        if windows_autostart_entry_owned(&body, legacy_name) {
            let _ = windows_reg_run_command(&["delete", RUN_KEY, "/v", legacy_name, "/f"]);
        }
    }
}

fn migrate_autostart(app: &AppHandle) {
    if !capabilities::current().autostart {
        return;
    }
    let login = app.autolaunch();
    let ensure_enabled = || -> Result<(), String> {
        if !login.is_enabled().unwrap_or(false) {
            login.enable().map_err(|err| err.to_string())?;
        }
        Ok(())
    };
    #[cfg(target_os = "linux")]
    if let Some(dir) = linux_autostart_dir() {
        let _ = migrate_linux_autostart_in(&dir, ensure_enabled);
    }
    #[cfg(target_os = "macos")]
    if let Some(dir) = nyx_core::paths::user_home().map(|h| h.join("Library/LaunchAgents")) {
        let _ = migrate_macos_autostart_in(&dir, ensure_enabled);
    }
    #[cfg(windows)]
    migrate_windows_autostart(ensure_enabled);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let _ = ensure_enabled;
}

fn cleanup_legacy_autostart() {
    #[cfg(target_os = "linux")]
    if let Some(dir) = linux_autostart_dir() {
        remove_legacy_linux_autostart_in(&dir);
    }
    #[cfg(windows)]
    remove_legacy_windows_autostart();
    #[cfg(target_os = "macos")]
    if let Some(dir) = nyx_core::paths::user_home().map(|h| h.join("Library/LaunchAgents")) {
        for legacy_name in [
            nyx_core::brand::LEGACY_AUTOSTART_NAME,
            LEGACY_WIN_OLD_AUTOSTART_NAME,
        ] {
            let path = dir.join(format!("{legacy_name}.plist"));
            if let Ok(contents) = std::fs::read_to_string(&path) {
                if autostart_entry_owned(&contents) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Settings → General → start at login, as the OS has it.
#[tauri::command]
pub async fn get_autostart(app: AppHandle) -> Result<bool, String> {
    capabilities::needs(capabilities::current().autostart, "Start at login")?;
    off_main(move || app.autolaunch().is_enabled().map_err(|err| err.to_string())).await?
}

#[tauri::command]
pub async fn set_autostart(app: AppHandle, on: bool) -> Result<bool, String> {
    capabilities::needs(capabilities::current().autostart, "Start at login")?;
    off_main_in_turn(move || {
        let login = app.autolaunch();
        if on {
            login.enable().map_err(|err| err.to_string())?;
            let active = login.is_enabled().map_err(|err| err.to_string())?;
            if active {
                cleanup_legacy_autostart();
            }
            Ok(active)
        } else {
            login.disable().map_err(|err| err.to_string())?;
            cleanup_legacy_autostart();
            login.is_enabled().map_err(|err| err.to_string())
        }
    })
    .await?
}

/// Settings → General → the summon hotkey. Saved only once it is set.
#[tauri::command]
pub async fn set_summon_hotkey(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().summon_hotkey, "The summon hotkey")?;
    off_main_in_turn(move || {
        hotkey(&app, on)?;
        let next = change_settings(&app.state::<ShellState>(), |now| {
            Ok(ShellSettings {
                summon_hotkey: on,
                ..now
            })
        })?;
        Ok(crate::view(&next))
    })
    .await?
}

#[tauri::command]
pub async fn set_notifications(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notifications: on,
            ..now
        })
    })
    .await
}

/// Settings → General: a failing print alerts in quiet hours and mid-game.
#[tauri::command]
pub async fn set_print_critical_alerts(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            print_critical_alerts: on,
            ..now
        })
    })
    .await
}

/// Settings → General: Print Lab alerts play the chime.
#[tauri::command]
pub async fn set_alert_chime(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            alert_chime: on,
            ..now
        })
    })
    .await
}

/// Settings → General / Bell header: Do Not Disturb.
#[tauri::command]
pub async fn set_dnd(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| Ok(ShellSettings { dnd: on, ..now })).await
}

/// Settings → General: Important only.
#[tauri::command]
pub async fn set_notify_important(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_important: on,
            ..now
        })
    })
    .await
}

/// Settings → General: Replies & agent runs.
#[tauri::command]
pub async fn set_notify_replies(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_replies: on,
            ..now
        })
    })
    .await
}

/// Settings → General: Print Lab alerts.
#[tauri::command]
pub async fn set_notify_print_lab(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_print_lab: on,
            ..now
        })
    })
    .await
}

/// Settings → General: Automations.
#[tauri::command]
pub async fn set_notify_automations(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_automations: on,
            ..now
        })
    })
    .await
}

/// Settings → General: App updates.
#[tauri::command]
pub async fn set_notify_updates(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_updates: on,
            ..now
        })
    })
    .await
}

/// Settings → General: Pulse & proactive.
#[tauri::command]
pub async fn set_notify_proactive(app: AppHandle, on: bool) -> Result<SettingsView, String> {
    capabilities::needs(capabilities::current().notifications, "Notifications")?;
    save_and_view(app, move |now| {
        Ok(ShellSettings {
            notify_proactive: on,
            ..now
        })
    })
    .await
}

/// Live Do Not Disturb / Quiet Hours / gaming state for the Bell muted mark
/// and in-app toast gate. Updates as those change without an app restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationStatus {
    pub dnd: bool,
    pub quiet: bool,
    pub gaming: bool,
}

#[tauri::command]
pub async fn get_notification_status(app: AppHandle) -> Result<NotificationStatus, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        let settings = crate::current(&state);
        NotificationStatus {
            dnd: settings.dnd,
            quiet: quiet_now(&state.config_dir, nyx_core::now_ms()),
            gaming: nyx_desktop::game_guard::peek().gaming,
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_ping_needs_notifications_a_background_window_and_no_quiet_hours() {
        assert!(companion_ping_ok(true, false, false));
        assert!(!companion_ping_ok(false, false, false), "notifications off");
        assert!(!companion_ping_ok(true, true, false), "window in front");
        assert!(!companion_ping_ok(true, false, true), "quiet hours");
    }

    #[test]
    fn reminder_pings_keep_the_day_count_across_a_reload() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-reminders-{}-{}",
            std::process::id(),
            nyx_core::new_token()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let day = "2026-11-18";
        let ask = nyx_core::pulse::PingAsk {
            time_sensitive: true,
            game_running: false,
            quiet_hours: false,
            day,
        };
        {
            let _lock = REMINDERS.lock().unwrap_or_else(|e| e.into_inner());
            let mut gate = nyx_core::pulse::PingGate::load(&dir);
            assert!(gate.take(&ask));
            assert!(gate.take(&ask));
            assert!(!gate.take(&ask));
            gate.save(&dir).expect("save");
        }
        assert!(dir.join(nyx_core::pulse::PING_GATE_FILE).is_file());
        let again = nyx_core::pulse::PingGate::load(&dir);
        assert_eq!(again.sent_on(day), 2);
        assert!(!again.may_ping(&ask));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_restart_restores_place_and_size_but_not_visibility_or_decorations() {
        let flags = restored_state();
        assert!(flags.contains(StateFlags::POSITION | StateFlags::SIZE | StateFlags::MAXIMIZED));
        assert!(!flags.contains(StateFlags::VISIBLE));
        assert!(!flags.contains(StateFlags::DECORATIONS));
    }

    #[test]
    fn deny_and_open_are_the_only_clicks() {
        assert_eq!(parse_action("deny"), Some(Clicked::Deny));
        assert_eq!(parse_action("open"), Some(Clicked::Open));
        assert_eq!(parse_action("tap"), Some(Clicked::Open));
        assert_eq!(parse_action("allow"), None);
        assert_eq!(parse_action("always"), None);
        assert_eq!(parse_action("Deny"), None);
        assert_eq!(parse_action(""), None);
    }

    #[test]
    fn an_ask_offers_open_and_deny_only() {
        let actions = ask_actions();
        let buttons: Vec<(&str, &str)> = actions
            .actions()
            .iter()
            .map(|action| (action.id(), action.title()))
            .collect();
        assert_eq!(actions.id(), "permission");
        assert_eq!(buttons, vec![("open", "Open"), ("deny", "Deny")]);
    }

    #[test]
    fn only_deny_answers_the_step() {
        assert_eq!(Clicked::Deny.answer(), Some(PermAnswer::Deny));
        assert_eq!(Clicked::Open.answer(), None);
        // A tap on the body opens the window and answers nothing.
        assert_eq!(parse_action("tap").and_then(Clicked::answer), None);
    }

    #[test]
    fn notifies_only_when_on_and_in_the_background() {
        assert!(!should_notify(true, true));
        assert!(should_notify(false, true));
        assert!(!should_notify(false, false));
        assert!(!should_notify(true, false));
    }

    #[test]
    fn a_stopped_or_halted_turn_is_not_called_finished() {
        assert!(says_finished("end_turn"));
        assert!(says_finished("error"));
        assert!(!says_finished("cancelled"));
        assert!(!says_finished("halted"));
        assert!(!says_finished("verification_exhausted:cargo test failed"));
    }

    #[test]
    fn the_hotkey_is_ctrl_shift_space_and_parses() {
        assert_eq!(SUMMON_HOTKEY, "CommandOrControl+Shift+Space");
        let parsed: tauri_plugin_global_shortcut::Shortcut =
            SUMMON_HOTKEY.parse().expect("a valid shortcut");
        assert_eq!(
            parsed,
            tauri_plugin_global_shortcut::Shortcut::new(
                Some(
                    tauri_plugin_global_shortcut::Modifiers::SHIFT
                        | if cfg!(target_os = "macos") {
                            tauri_plugin_global_shortcut::Modifiers::SUPER
                        } else {
                            tauri_plugin_global_shortcut::Modifiers::CONTROL
                        }
                ),
                tauri_plugin_global_shortcut::Code::Space,
            )
        );
    }

    #[test]
    fn a_login_start_stays_in_the_tray_only_when_closing_keeps_it_there() {
        let login = ["/usr/bin/loadout", "--autostart"];
        let opened = ["/usr/bin/loadout"];
        assert!(at_login(login));
        assert!(!at_login(opened));
        assert!(!at_login(["/usr/bin/loadout", "--autostart=no"]));
        assert!(starts_hidden(login, true));
        assert!(!starts_hidden(login, false));
        assert!(!starts_hidden(opened, true));
    }

    #[test]
    fn classic_tray_flags_start_like_a_login_start() {
        assert!(at_login(["/usr/bin/grokhub-shell", "--agent"]));
        assert!(at_login(["/usr/bin/grokhub-shell", "--tray"]));
        assert!(!at_login(["/usr/bin/grokhub-shell"]));
        assert!(!at_login(["/usr/bin/grokhub-shell", "--trayicon"]));
        assert!(starts_hidden(["/usr/bin/grokhub-shell", "--tray"], true));
        assert!(!starts_hidden(["/usr/bin/grokhub-shell", "--agent"], false));
    }

    fn ask(conversation: &str, call: &str) -> Ask {
        Ask {
            conversation_id: conversation.into(),
            call_id: call.into(),
        }
    }

    #[test]
    fn a_notification_answers_its_ask_once() {
        let pending = Pending::default();
        let first = pending.add(ask("c1", "call-1"));
        let second = pending.add(ask("c1", "call-2"));
        assert_eq!((first, second), (1, 2));
        let mut sent = Vec::new();
        assert_eq!(
            pending.answer_notification(first, |a| sent.push(a.call_id.clone())),
            Some(ask("c1", "call-1"))
        );
        assert_eq!(
            pending.answer_notification(first, |_| panic!("twice")),
            None
        );
        assert_eq!(pending.answer_notification(99, |_| panic!("unknown")), None);
        assert_eq!(sent, vec!["call-1".to_string()]);
    }

    #[test]
    fn the_window_answering_first_disarms_the_notification() {
        let pending = Pending::default();
        let id = pending.add(ask("c1", "call-1"));
        let mut sent = 0;
        assert_eq!(
            pending.answer_window("c1", "call-1", || sent += 1),
            Some(id)
        );
        // The window's answer always goes through, notification or not.
        assert_eq!(pending.answer_window("c1", "call-1", || sent += 1), None);
        assert_eq!(sent, 2);
        assert_eq!(
            pending.answer_notification(id, |_| panic!("disarmed")),
            None
        );
    }

    #[test]
    fn a_finished_turn_takes_down_only_its_own_asks() {
        let pending = Pending::default();
        let a = pending.add(ask("c1", "x"));
        let b = pending.add(ask("c2", "y"));
        let c = pending.add(ask("c1", "z"));
        let mut ended = pending.end("c1");
        ended.sort_unstable();
        assert_eq!(ended, vec![a, c]);
        assert_eq!(pending.end("c1"), Vec::<i32>::new());
        assert_eq!(pending.answer_notification(b, |_| {}), Some(ask("c2", "y")));
    }

    #[test]
    fn viewed_chat_state_only_suppresses_its_own_focused_reply() {
        let pending = Pending::default();
        pending.set_viewed_chat(Some("chat-a".into()));
        assert!(pending.viewing_reply(true, "chat-a"));
        assert!(!pending.viewing_reply(true, "chat-b"));
        assert!(!pending.viewing_reply(false, "chat-a"));
        pending.set_viewed_chat(None);
        assert!(!pending.viewing_reply(true, "chat-a"));
    }

    #[test]
    fn ids_skip_zero_when_they_wrap() {
        let pending = Pending {
            next: AtomicI32::new(-1),
            ..Pending::default()
        };
        assert_eq!(pending.fresh_id(), 1);
        assert_eq!(pending.fresh_id(), 2);
    }

    #[test]
    fn detail_is_one_short_line() {
        assert_eq!(short("rm  -rf\n build", 120), "rm -rf build");
        assert_eq!(short("abcdef", 4), "abc…");
        assert_eq!(short("abcd", 4), "abcd");
    }

    #[test]
    fn a_notification_answer_reaches_the_page_as_answered() {
        use crate::agent::{answer_word, parse_answer};
        let answered = serde_json::to_value(UiEvent::Answered {
            id: "c".into(),
            answer: answer_word(PermAnswer::Deny).into(),
        })
        .expect("json");
        assert_eq!(
            answered,
            serde_json::json!({"kind": "answered", "id": "c", "answer": "deny"})
        );
        for answer in [PermAnswer::Allow, PermAnswer::Always, PermAnswer::Deny] {
            assert_eq!(parse_answer(answer_word(answer)), Ok(answer));
        }
        assert_eq!(answer_word(PermAnswer::Cancel), "deny");
    }

    #[test]
    fn tier_table_maps_every_notification_kind() {
        use NotificationKind::*;
        let table = [
            (PermissionAsk, NotificationTier::Critical),
            (PrintFailure, NotificationTier::Critical),
            (ReplyFinished, NotificationTier::Urgent),
            (WorkboardBlocked, NotificationTier::Urgent),
            (ChannelPairing, NotificationTier::Urgent),
            (AutomationFinished, NotificationTier::Standard),
            (PrintStatus, NotificationTier::Standard),
            (GameLaunch, NotificationTier::Quiet),
            (ProactiveReminder, NotificationTier::Quiet),
        ];
        for (kind, want) in table {
            assert_eq!(tier(kind), want, "{kind:?}");
        }
    }

    const BASE: DeliveryInput = DeliveryInput {
        kind: NotificationKind::AutomationFinished,
        enabled: true,
        notify_important: false,
        focused: false,
        quiet: false,
        gaming: false,
        dnd: false,
        remote_owned: false,
        notify_replies: true,
        notify_print_lab: true,
        notify_automations: true,
        notify_updates: true,
        notify_proactive: true,
        critical_prints: true,
        chime: false,
    };
    const SHOWN: DeliveryDecision = DeliveryDecision {
        os_toast: true,
        chime: false,
    };
    const NOTHING: DeliveryDecision = DeliveryDecision {
        os_toast: false,
        chime: false,
    };

    #[test]
    fn channel_pairing_is_urgent_and_hushed_by_dnd() {
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::ChannelPairing,
                ..BASE
            }),
            SHOWN
        );
        for hush in [
            DeliveryInput {
                kind: NotificationKind::ChannelPairing,
                dnd: true,
                ..BASE
            },
            DeliveryInput {
                kind: NotificationKind::ChannelPairing,
                quiet: true,
                ..BASE
            },
            DeliveryInput {
                kind: NotificationKind::ChannelPairing,
                gaming: true,
                ..BASE
            },
        ] {
            assert_eq!(decide_delivery(hush), NOTHING);
        }
    }

    #[test]
    fn deliver_gate_suppresses_when_focused_and_enforces_tier_rules() {
        assert_eq!(decide_delivery(BASE), SHOWN);
        // Any focused app window suppresses the toast.
        assert_eq!(
            decide_delivery(DeliveryInput {
                focused: true,
                kind: NotificationKind::PermissionAsk,
                ..BASE
            }),
            NOTHING
        );
        // "Only important" drops Standard automation finishes but keeps asks.
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_important: true,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_important: true,
                kind: NotificationKind::PermissionAsk,
                ..BASE
            }),
            SHOWN
        );
        // Quiet reminders respect both quiet hours and active gaming.
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::ProactiveReminder,
                gaming: true,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::GameLaunch,
                quiet: true,
                ..BASE
            }),
            NOTHING
        );
        // Notifications switched off, or a chat a paired browser owns: nothing.
        assert_eq!(
            decide_delivery(DeliveryInput {
                enabled: false,
                kind: NotificationKind::PrintFailure,
                chime: true,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                remote_owned: true,
                kind: NotificationKind::ReplyFinished,
                ..BASE
            }),
            NOTHING
        );
    }

    #[test]
    fn quiet_hours_and_a_game_hold_urgent_and_standard_but_not_critical() {
        use NotificationKind::*;
        for kind in [
            ReplyFinished,
            WorkboardBlocked,
            AutomationFinished,
            PrintStatus,
        ] {
            assert_eq!(
                decide_delivery(DeliveryInput {
                    kind,
                    quiet: true,
                    ..BASE
                }),
                NOTHING,
                "{kind:?} in quiet hours"
            );
            assert_eq!(
                decide_delivery(DeliveryInput {
                    kind,
                    gaming: true,
                    ..BASE
                }),
                NOTHING,
                "{kind:?} mid-game"
            );
            assert_eq!(decide_delivery(DeliveryInput { kind, ..BASE }), SHOWN);
        }
        for kind in [PrintFailure, PermissionAsk] {
            assert_eq!(
                decide_delivery(DeliveryInput {
                    kind,
                    quiet: true,
                    gaming: true,
                    notify_important: true,
                    ..BASE
                }),
                SHOWN,
                "{kind:?} is critical"
            );
        }
    }

    #[test]
    fn the_print_failure_bypass_is_one_switch_and_asks_never_lose_it() {
        let off = DeliveryInput {
            critical_prints: false,
            quiet: true,
            ..BASE
        };
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::PrintFailure,
                ..off
            }),
            NOTHING,
            "with the switch off a failing print waits out quiet hours"
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::PrintFailure,
                quiet: false,
                gaming: true,
                ..off
            }),
            NOTHING
        );
        // Still important: "Only important" never hides a failing print.
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::PrintFailure,
                quiet: false,
                notify_important: true,
                ..off
            }),
            SHOWN
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::PermissionAsk,
                ..off
            }),
            SHOWN
        );
    }

    #[test]
    fn dnd_and_category_toggles_gate_os_toasts_like_quiet_hours() {
        assert_eq!(
            decide_delivery(DeliveryInput {
                dnd: true,
                kind: NotificationKind::ReplyFinished,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                dnd: true,
                kind: NotificationKind::PrintFailure,
                ..BASE
            }),
            SHOWN,
            "critical print breaks through DND when the bypass is on"
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                dnd: true,
                critical_prints: false,
                kind: NotificationKind::PrintFailure,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_automations: false,
                ..BASE
            }),
            NOTHING
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_automations: false,
                kind: NotificationKind::ReplyFinished,
                ..BASE
            }),
            SHOWN,
            "another category still delivers"
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_print_lab: false,
                kind: NotificationKind::PrintFailure,
                ..BASE
            }),
            NOTHING,
            "Print Lab off also silences critical alerts"
        );
        assert_eq!(
            decide_delivery(DeliveryInput {
                notify_replies: false,
                kind: NotificationKind::PermissionAsk,
                ..BASE
            }),
            SHOWN,
            "permission asks stay interruptible"
        );
    }

    #[test]
    fn the_chime_is_for_print_lab_alerts_that_may_interrupt_now() {
        let on = DeliveryInput {
            chime: true,
            ..BASE
        };
        let chimes = |input| decide_delivery(input).chime;
        assert!(chimes(DeliveryInput {
            kind: NotificationKind::PrintFailure,
            ..on
        }));
        assert!(chimes(DeliveryInput {
            kind: NotificationKind::PrintStatus,
            ..on
        }));
        // The window in front still chimes: its toast is easy to miss.
        assert_eq!(
            decide_delivery(DeliveryInput {
                kind: NotificationKind::PrintFailure,
                focused: true,
                ..on
            }),
            DeliveryDecision {
                os_toast: false,
                chime: true
            }
        );
        assert!(!chimes(DeliveryInput {
            kind: NotificationKind::PrintStatus,
            quiet: true,
            ..on
        }));
        assert!(chimes(DeliveryInput {
            kind: NotificationKind::PrintFailure,
            quiet: true,
            ..on
        }));
        assert!(!chimes(DeliveryInput {
            kind: NotificationKind::ReplyFinished,
            ..on
        }));
        assert!(!chimes(DeliveryInput {
            kind: NotificationKind::PrintFailure,
            ..BASE
        }));
    }

    #[test]
    fn a_finished_reply_names_the_app_and_the_chat() {
        let product = nyx_core::brand::product_name();
        assert_eq!(
            reply_finished_body(product, Some("Trip plans")),
            format!("{product} finished replying in Trip plans")
        );
        for untitled in [None, Some(""), Some("  \n ")] {
            assert_eq!(
                reply_finished_body(product, untitled),
                format!("{product} finished replying in your chat")
            );
        }
        assert!(!reply_finished_body(product, Some("Trip plans")).contains("Grok's"));
        assert_eq!(
            reply_finished_body("App", Some(&"x".repeat(200))),
            format!("App finished replying in {}…", "x".repeat(59))
        );
        assert_eq!(chat_of("shell-c9~side-2"), "shell-c9");
        assert_eq!(chat_of("shell-c9"), "shell-c9");
    }

    #[test]
    fn a_click_finds_its_notification_target_and_only_the_oldest_drop() {
        let pending = Pending::default();
        let chat = |n: i32| DeepLink::Chat {
            id: format!("shell-{n}"),
        };
        pending.remember(1, chat(1));
        pending.remember(
            2,
            DeepLink::PrintLab {
                printer: "voron".into(),
            },
        );
        assert_eq!(pending.link(1), Some(chat(1)));
        assert_eq!(pending.link(1), Some(chat(1)), "a second click still lands");
        assert_eq!(pending.link(99), None);
        // 63 more: 65 remembered in all, so exactly one drops. Notification 1
        // was clicked last, so the unclicked 2 is the oldest.
        for n in 3..=65 {
            pending.remember(n, chat(n));
        }
        assert_eq!(pending.links().len(), LINKS_KEPT);
        assert_eq!(pending.link(2), None, "the oldest unclicked target dropped");
        assert_eq!(pending.link(1), Some(chat(1)));
        assert_eq!(pending.link(3), Some(chat(3)));
        assert_eq!(pending.link(65), Some(chat(65)));
        // The same id again replaces its target instead of holding two.
        pending.remember(65, DeepLink::Automations);
        assert_eq!(pending.links().len(), LINKS_KEPT);
        assert_eq!(pending.link(65), Some(DeepLink::Automations));
    }

    #[test]
    fn a_click_target_reaches_the_page_tagged_by_kind() {
        let json = |link: DeepLink| serde_json::to_value(link).unwrap();
        assert_eq!(
            json(DeepLink::Chat {
                id: "shell-c9".into()
            }),
            serde_json::json!({ "kind": "chat", "id": "shell-c9" })
        );
        assert_eq!(
            json(DeepLink::PrintLab {
                printer: "voron".into()
            }),
            serde_json::json!({ "kind": "printLab", "printer": "voron" })
        );
        assert_eq!(
            json(DeepLink::Automations),
            serde_json::json!({ "kind": "automations" })
        );
        assert_eq!(
            json(DeepLink::Workboard),
            serde_json::json!({ "kind": "workboard" })
        );
        assert_eq!(
            json(DeepLink::Pulse),
            serde_json::json!({ "kind": "pulse" })
        );
        assert_eq!(
            json(DeepLink::Channels),
            serde_json::json!({ "kind": "channels" })
        );
    }

    #[test]
    fn a_reminder_that_was_not_sent_gives_its_slot_back() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-reminder-refund-{}-{}",
            std::process::id(),
            nyx_core::new_token()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let day = "2026-11-18";
        let ask = nyx_core::pulse::PingAsk {
            time_sensitive: true,
            game_running: false,
            quiet_hours: false,
            day,
        };
        let sent_on = || nyx_core::pulse::PingGate::load(&dir).sent_on(day);
        // Busy, or the notification was held back: the day's count is untouched.
        for _ in 0..5 {
            assert!(!with_reminder_slot(&dir, &ask, || false));
            assert_eq!(sent_on(), 0);
        }
        // The slot is held while the notification goes out.
        assert!(with_reminder_slot(&dir, &ask, || {
            assert_eq!(sent_on(), 1);
            true
        }));
        assert_eq!(sent_on(), 1);
        assert!(with_reminder_slot(&dir, &ask, || true));
        assert_eq!(sent_on(), 2);
        // The day is spent: nothing is asked to send, and nothing is refunded.
        assert!(!with_reminder_slot(&dir, &ask, || panic!("no slot left")));
        assert_eq!(sent_on(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tray_tooltip_shows_the_count_the_bell_last_reported() {
        let product = nyx_core::brand::product_name();
        // What `set_tray_unread` stores is the whole count, never an increment.
        UNREAD_COUNT.store(4, Ordering::Relaxed);
        assert_eq!(current_tray_tooltip(), format!("{product} • 4 unread"));
        UNREAD_COUNT.store(1, Ordering::Relaxed);
        WAKE_LISTENING.store(true, Ordering::Relaxed);
        assert_eq!(
            current_tray_tooltip(),
            format!("{product} • 1 unread • Mic listening locally")
        );
        WAKE_LISTENING.store(false, Ordering::Relaxed);
        UNREAD_COUNT.store(0, Ordering::Relaxed);
        assert_eq!(current_tray_tooltip(), product);
    }

    #[test]
    fn tray_tooltip_shows_unread_count_only_when_nonzero() {
        let product = nyx_core::brand::product_name();
        assert_eq!(tray_tooltip(0), product);
        assert_eq!(tray_tooltip(3), format!("{product} • 3 unread"));
        assert_eq!(
            tray_tooltip_with_mic(0, true),
            format!("{product} • Mic listening locally")
        );
        assert_eq!(
            tray_tooltip_with_mic(2, true),
            format!("{product} • 2 unread • Mic listening locally")
        );
    }

    #[test]
    fn autostart_migration_creates_one_new_entry_and_spares_foreign_files() {
        let root = std::env::temp_dir().join(format!("gh-autostart-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let old_desktop = root.join("Loadout.desktop");
        let new_desktop = root.join(format!("{}.desktop", nyx_core::brand::AUTOSTART_NAME));
        std::fs::write(
            &old_desktop,
            "[Desktop Entry]\nName=Loadout\nExec=/usr/bin/grokhub-shell --autostart\n",
        )
        .unwrap();

        let migrated = migrate_linux_autostart_in(&root, || {
            std::fs::write(
                &new_desktop,
                "[Desktop Entry]\nName=Nyx Agent\nExec=/usr/bin/nyx-agent --autostart\n",
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(migrated);
        assert!(
            !old_desktop.exists(),
            "legacy Loadout entry should be removed"
        );
        assert!(new_desktop.is_file(), "Nyx Agent entry should be written");

        // Disabling removes the new entry cleanly leaving zero app entries.
        std::fs::remove_file(&new_desktop).unwrap();
        remove_legacy_linux_autostart_in(&root);
        assert!(!new_desktop.exists());
        assert!(!old_desktop.exists());

        // Foreign file with the same name is never touched.
        std::fs::write(
            &old_desktop,
            "[Desktop Entry]\nName=Other Tool\nExec=/usr/bin/other-tool\n",
        )
        .unwrap();
        let skipped = migrate_linux_autostart_in(&root, || {
            panic!("foreign desktop entry must not enable autostart")
        })
        .unwrap();
        assert!(!skipped);
        assert!(old_desktop.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_reg_autostart_ownership_ignores_value_name_column() {
        let foreign_loadout = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    Loadout    REG_SZ    \"C:\\Program Files\\ForeignApp\\foreign.exe\" --minimized\r\n";
        assert!(!windows_autostart_entry_owned(foreign_loadout, "Loadout"));

        let foreign_grokhub_shell = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    GrokHub Shell    REG_SZ    \"C:\\Program Files\\Other\\other.exe\"\r\n";
        assert!(!windows_autostart_entry_owned(
            foreign_grokhub_shell,
            "GrokHub Shell"
        ));

        let owned_loadout = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    Loadout    REG_SZ    \"C:\\Users\\alice\\AppData\\Local\\Loadout\\Loadout.exe\"\r\n";
        assert!(windows_autostart_entry_owned(owned_loadout, "Loadout"));

        let owned_grokhub = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    GrokHub Shell    REG_SZ    \"C:\\Users\\alice\\AppData\\Local\\GrokHub Shell\\grokhub-shell.exe\" --autostart\r\n";
        assert!(windows_autostart_entry_owned(
            owned_grokhub,
            "GrokHub Shell"
        ));

        let non_string = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    Loadout    REG_DWORD    0x1\r\n";
        assert!(!windows_autostart_entry_owned(non_string, "Loadout"));
    }
}
