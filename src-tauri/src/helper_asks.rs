//! Questions from background helpers. A helper that runs after its chat's
//! reply ended (a background subagent) asks through the agent's side queue,
//! not through the reply's own event stream. This drains that queue, sends
//! each ask to the page as a chat event marked `helper`, and keeps it until
//! it is answered, so a chat opened later still shows it.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use nyx_agent::SideEvent;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::agent::UiEvent;
use crate::{ShellState, Turn};

/// How often the side queue is read.
pub const TICK: std::time::Duration = std::time::Duration::from_millis(250);

/// Consecutive auto-wakes of one idle chat before it waits for the person.
pub const MAX_WAKES: u32 = 3;

/// The turn a finished helper starts. The notice itself is injected by the
/// run; this line only starts that turn. Nothing in it counts as typed.
pub const WAKE_TEXT: &str = "A background helper finished. Read the notice and continue.";

/// A chat event from a helper. The page shows it whether or not that chat's
/// reply is still running, since the helper outlives the reply.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HelperEvent<'a> {
    conversation_id: &'a str,
    event: &'a UiEvent,
    helper: bool,
}

fn pending() -> &'static Pending {
    static PENDING: std::sync::OnceLock<Pending> = std::sync::OnceLock::new();
    PENDING.get_or_init(Pending::default)
}

/// Reads the side queue for the life of the app and sends each helper's
/// question to the page, with a desktop notice like the chat's own.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || loop {
        for (chat, event) in pending().take(nyx_agent::drain_side_events()) {
            // A helper's question turns its task to "Needs you".
            crate::task_feed::touch(&chat);
            #[cfg(desktop)]
            crate::os_extras::on_chat_event(&app, &chat, &event);
            let _ = app.emit(
                crate::CHAT_EVENT,
                HelperEvent {
                    conversation_id: &chat,
                    event: &event,
                    helper: true,
                },
            );
        }
        // One nudge per chat whose tasks changed since the last tick.
        for chat in crate::task_feed::take() {
            let _ = app.emit(
                crate::TASKS_EVENT,
                crate::task_feed::TasksChanged {
                    conversation_id: &chat,
                },
            );
        }
        wake_idle(&app);
        std::thread::sleep(TICK);
    });
}

/// The helper questions a chat still waits on, for a chat opened later.
pub fn waiting(chat: &str) -> Vec<UiEvent> {
    pending().waiting(chat)
}

/// Every helper question still waiting, by chat: the decision inbox's
/// helper rows.
pub fn all_waiting() -> Vec<(String, UiEvent)> {
    pending().all_waiting()
}

/// The question `id` in `chat` was answered.
pub fn answered(chat: &str, id: &str) {
    crate::task_feed::touch(chat);
    pending().answered(chat, id);
    let mut asks = turn_asks().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = asks.get_mut(chat) {
        list.retain(|ask| ask != id);
        if list.is_empty() {
            asks.remove(chat);
        }
    }
}

/// The chat's worker ended, and its helpers with it: nothing waits now.
pub fn chat_ended(chat: &str) {
    pending().chat_ended(chat);
    turn_ended(chat);
    crate::task_feed::touch(chat);
}

/// The ids of the asks a lead session's running turn waits on. Such an ask
/// (the lead's own, or a foreground helper's) is shown by the turn's own
/// stream, so only its id is kept here and no card is shown twice.
fn turn_asks() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static ASKS: std::sync::OnceLock<Mutex<HashMap<String, Vec<String>>>> =
        std::sync::OnceLock::new();
    ASKS.get_or_init(Mutex::default)
}

/// Reads one event of a lead session's turn and keeps it when it is an ask.
pub fn turn_ask(chat: &str, ui: &UiEvent) {
    let Some(id) = ask_id(ui) else {
        return;
    };
    turn_asks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(chat.to_string())
        .or_default()
        .push(id.to_string());
}

/// The chats with a turn running now.
fn turns() -> &'static Mutex<std::collections::HashSet<String>> {
    static TURNS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    TURNS.get_or_init(Mutex::default)
}

/// The chat's turn started.
pub fn turn_started(chat: &str) {
    turns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(chat.to_string());
}

/// True while a turn of the chat runs.
pub fn in_turn(chat: &str) -> bool {
    turns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(chat)
}

/// The chat's turn ended: none of its asks waits now.
pub fn turn_ended(chat: &str) {
    turns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(chat);
    turn_asks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(chat);
}

/// The person sent a message: auto-wake may run again on this chat.
pub fn user_spoke(chat: &str) {
    wakes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .spoke(chat);
}

/// The person stopped this chat. A finished helper does not start it again
/// until they send a message.
pub fn user_cancelled(chat: &str) {
    wakes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancelled(chat);
}

/// Facts the wake decision reads. The tick fills these from the live chat.
#[derive(Debug, Clone, Copy)]
pub struct WakeLook {
    pub busy: bool,
    pub needs_you: bool,
    pub halted: bool,
    pub paused: bool,
    pub cancelled: bool,
    pub notices: bool,
    pub wakes: u32,
    pub in_flight: bool,
    pub side: bool,
    pub scratch: bool,
}

/// An idle chat with an unread helper notice starts a turn, unless the
/// person stopped it, it is waiting on them, or it already woke three times.
pub fn may_wake(look: &WakeLook) -> bool {
    look.notices
        && !look.busy
        && !look.needs_you
        && !look.halted
        && !look.paused
        && !look.cancelled
        && !look.in_flight
        && !look.side
        && !look.scratch
        && look.wakes < MAX_WAKES
}

#[derive(Default)]
struct WakeBook {
    wakes: HashMap<String, u32>,
    cancelled: HashSet<String>,
    in_flight: HashSet<String>,
}

impl WakeBook {
    fn spoke(&mut self, chat: &str) {
        self.wakes.remove(chat);
        self.cancelled.remove(chat);
    }

    fn cancelled(&mut self, chat: &str) {
        self.cancelled.insert(chat.to_string());
    }

    fn claim(&mut self, chat: &str) -> bool {
        if !self.in_flight.insert(chat.to_string()) {
            return false;
        }
        *self.wakes.entry(chat.to_string()).or_insert(0) += 1;
        true
    }

    fn release(&mut self, chat: &str) {
        self.in_flight.remove(chat);
    }

    fn count(&self, chat: &str) -> u32 {
        self.wakes.get(chat).copied().unwrap_or(0)
    }

    fn is_cancelled(&self, chat: &str) -> bool {
        self.cancelled.contains(chat)
    }

    fn is_in_flight(&self, chat: &str) -> bool {
        self.in_flight.contains(chat)
    }
}

fn wakes() -> &'static Mutex<WakeBook> {
    static WAKES: std::sync::OnceLock<Mutex<WakeBook>> = std::sync::OnceLock::new();
    WAKES.get_or_init(Mutex::default)
}

/// Starts a turn on each idle chat that has an unread helper notice.
fn wake_idle(app: &AppHandle) {
    let state = app.state::<ShellState>();
    let open: Vec<(String, std::sync::Arc<crate::agent::Session>)> = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(id, session)| (id.clone(), std::sync::Arc::clone(session)))
        .collect();
    for (chat, session) in open {
        let hub = nyx_agent::hub_for(&chat);
        let look = {
            let book = wakes().lock().unwrap_or_else(|e| e.into_inner());
            WakeLook {
                busy: session.busy() || in_turn(&chat),
                needs_you: needs_you(&chat),
                halted: hub.is_halted(),
                paused: session.paused(),
                cancelled: book.is_cancelled(&chat),
                notices: hub.has_notices(),
                wakes: book.count(&chat),
                in_flight: book.is_in_flight(&chat),
                side: chat.contains(crate::turns::SIDE_MARK),
                scratch: nyx_agent::scratch::is_scratch(&chat),
            }
        };
        if !may_wake(&look) {
            continue;
        }
        {
            let mut book = wakes().lock().unwrap_or_else(|e| e.into_inner());
            if !book.claim(&chat) {
                continue;
            }
        }
        let awake = UiEvent::Awake;
        let _ = app.emit(
            crate::CHAT_EVENT,
            crate::ChatEvent {
                conversation_id: &chat,
                event: &awake,
            },
        );
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<ShellState>();
            let turn = Turn {
                text: WAKE_TEXT.to_string(),
                typed: nyx_core::Typed::nothing(),
                mode: None,
                attachments: Vec::new(),
                clock: None,
                print_lab_view: None,
                plan: nyx_agent::PlanRunCtx::nyx(nyx_core::wire::PlanTrigger::Helper),
            };
            let settings = crate::current(&state);
            let _ = crate::chat_turn(app.clone(), &state, chat.clone(), turn, settings).await;
            wakes()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .release(&chat);
        });
    }
}

/// True while the session waits on the person: a background helper's
/// question, or an ask of the running turn.
pub fn needs_you(chat: &str) -> bool {
    !pending().waiting(chat).is_empty()
        || turn_asks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(chat)
}

/// Asks waiting for an answer, by chat.
#[derive(Default)]
pub struct Pending {
    asks: Mutex<HashMap<String, Vec<UiEvent>>>,
}

impl Pending {
    /// Turns side events into page events and keeps the asks. Task and plan
    /// rows are dropped: the page has no row for them yet.
    pub fn take(&self, events: Vec<SideEvent>) -> Vec<(String, UiEvent)> {
        let mut out = Vec::new();
        let mut asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        for event in events {
            let chat = event.session().to_string();
            let Some(ui) = ask_event(event) else {
                continue;
            };
            asks.entry(chat.clone()).or_default().push(ui.clone());
            out.push((chat, ui));
        }
        out
    }

    /// The asks a chat still owes an answer to, oldest first.
    pub fn waiting(&self, chat: &str) -> Vec<UiEvent> {
        self.asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat)
            .cloned()
            .unwrap_or_default()
    }

    /// Every chat's asks, chats in id order so the inbox's rows don't
    /// shuffle between reads.
    pub fn all_waiting(&self) -> Vec<(String, UiEvent)> {
        let asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        let mut chats: Vec<&String> = asks.keys().collect();
        chats.sort();
        chats
            .into_iter()
            .flat_map(|chat| asks[chat].iter().map(move |ui| (chat.clone(), ui.clone())))
            .collect()
    }

    /// The ask `id` was answered (or its chat closed it).
    pub fn answered(&self, chat: &str, id: &str) {
        let mut asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = asks.get_mut(chat) {
            list.retain(|ui| ask_id(ui) != Some(id));
            if list.is_empty() {
                asks.remove(chat);
            }
        }
    }

    /// The chat's helpers stopped with its worker.
    pub fn chat_ended(&self, chat: &str) {
        self.asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(chat);
    }
}

fn ask_id(ui: &UiEvent) -> Option<&str> {
    match ui {
        UiEvent::Permission { id, .. } | UiEvent::Elicit { id, .. } => Some(id),
        _ => None,
    }
}

fn ask_event(event: SideEvent) -> Option<UiEvent> {
    match event {
        SideEvent::Permission(ask) => Some(UiEvent::Permission {
            hard: crate::agent::ask_is_hard(&ask),
            id: ask.tool_call_id,
            title: ask.title,
            action: ask.action,
            reason: ask.reason,
        }),
        SideEvent::Elicit(ask) => Some(UiEvent::Elicit {
            id: ask.tool_call_id,
            server: ask.server_name,
            message: ask.message,
            mode: ask.mode,
            url: ask.url,
            field_name: ask.field_name,
            field_title: ask.field_title,
            secret: ask.secret,
            options: ask.options,
            chips: Vec::new(),
        }),
        SideEvent::Task { .. } | SideEvent::Plan { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::wire::PermissionAsk;

    fn permission(chat: &str, id: &str) -> SideEvent {
        SideEvent::Permission(PermissionAsk {
            rpc_id: serde_json::Value::String(id.into()),
            session_id: chat.into(),
            title: "run_command".into(),
            tool_call_id: id.into(),
            action: "cargo test".into(),
            reason: "check the fix".into(),
            reject_option: Some("denied".into()),
            hard: false,
        })
    }

    #[test]
    fn a_helper_ask_is_kept_until_answered_and_tasks_are_dropped() {
        let pending = Pending::default();
        let sent = pending.take(vec![
            permission("chat-a", "c1"),
            SideEvent::Task {
                session: "chat-a".into(),
                id: "a1".into(),
                title: "look".into(),
                done: false,
            },
            permission("chat-b", "c2"),
        ]);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, "chat-a");
        assert_eq!(
            sent[0].1,
            UiEvent::Permission {
                id: "c1".into(),
                title: "run_command".into(),
                action: "cargo test".into(),
                reason: "check the fix".into(),
                hard: false,
            }
        );
        assert_eq!(pending.waiting("chat-a").len(), 1);
        pending.answered("chat-a", "c1");
        assert!(pending.waiting("chat-a").is_empty());
        assert_eq!(pending.waiting("chat-b").len(), 1);
        pending.answered("chat-b", "nope");
        assert_eq!(pending.waiting("chat-b").len(), 1);
        pending.chat_ended("chat-b");
        assert!(pending.waiting("chat-b").is_empty());
    }

    #[test]
    fn an_idle_chat_wakes_for_an_unread_helper_notice() {
        let ready = WakeLook {
            busy: false,
            needs_you: false,
            halted: false,
            paused: false,
            cancelled: false,
            notices: true,
            wakes: 0,
            in_flight: false,
            side: false,
            scratch: false,
        };
        assert!(may_wake(&ready));
        assert!(!may_wake(&WakeLook {
            busy: true,
            ..ready
        }));
        assert!(!may_wake(&WakeLook {
            cancelled: true,
            ..ready
        }));
        assert!(!may_wake(&WakeLook {
            halted: true,
            ..ready
        }));
        assert!(!may_wake(&WakeLook {
            notices: false,
            ..ready
        }));
        assert!(!may_wake(&WakeLook {
            wakes: MAX_WAKES,
            ..ready
        }));
        assert!(may_wake(&WakeLook {
            wakes: MAX_WAKES - 1,
            ..ready
        }));
    }

    #[test]
    fn stopping_the_chat_blocks_wake_until_the_person_sends_again() {
        let mut book = WakeBook::default();
        assert!(book.claim("chat-a"));
        assert_eq!(book.count("chat-a"), 1);
        assert!(!book.claim("chat-a"));
        book.release("chat-a");
        assert!(book.claim("chat-a"));
        book.release("chat-a");
        assert!(book.claim("chat-a"));
        book.release("chat-a");
        assert_eq!(book.count("chat-a"), 3);
        book.cancelled("chat-a");
        assert!(book.is_cancelled("chat-a"));
        book.spoke("chat-a");
        assert!(!book.is_cancelled("chat-a"));
        assert_eq!(book.count("chat-a"), 0);
        assert!(book.claim("chat-a"));
        assert_eq!(book.count("chat-a"), 1);
    }

    #[test]
    fn a_turn_ask_waits_until_it_is_answered_or_the_turn_ends() {
        let chat = "turn-ask-test";
        let ask = |id: &str| UiEvent::Permission {
            id: id.into(),
            title: "write".into(),
            action: "note.txt".into(),
            reason: String::new(),
            hard: false,
        };
        assert!(!needs_you(chat));
        assert!(!in_turn(chat));
        turn_started(chat);
        assert!(in_turn(chat));
        turn_ask(
            chat,
            &UiEvent::Text {
                text: "reading".into(),
            },
        );
        assert!(!needs_you(chat));

        turn_ask(chat, &ask("p1"));
        assert!(needs_you(chat));
        assert_eq!(waiting(chat), Vec::<UiEvent>::new());
        answered(chat, "other");
        assert!(needs_you(chat));
        answered(chat, "p1");
        assert!(!needs_you(chat));

        turn_ask(chat, &ask("p2"));
        assert!(needs_you(chat));
        turn_ended(chat);
        assert!(!needs_you(chat));
        assert!(!in_turn(chat));

        turn_ask(chat, &ask("p3"));
        chat_ended(chat);
        assert!(!needs_you(chat));
        assert_eq!(waiting(chat), Vec::<UiEvent>::new());
    }
}
