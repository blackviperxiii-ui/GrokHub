//! Map an MCP `elicitation/create` request onto the cabin `ElicitAsk` card.
//! Unattended runs decline without showing the card.

use std::cell::Cell;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::CancelToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitView {
    pub id: String,
    pub server_name: String,
    pub message: String,
    pub mode: String,
    pub url: String,
    pub elicitation_id: String,
    pub field_name: Option<String>,
    pub field_title: String,
    pub secret: bool,
    /// Answers to tap instead of typing; empty for MCP forms and plans.
    pub options: Vec<nyx_core::wire::ElicitChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitNote {
    pub id: String,
    pub action: String,
    pub content: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ElicitAnswer {
    Accept(Value),
    Decline,
    Cancel,
}

pub struct ElicitInbox {
    rx: Mutex<Receiver<ElicitNote>>,
}

impl ElicitInbox {
    pub fn pair() -> (Sender<ElicitNote>, Self) {
        let (tx, rx) = mpsc::channel();
        (tx, Self { rx: Mutex::new(rx) })
    }
}

/// Stack frame for one `with_elicit` call. The closures stay on the caller's stack.
/// Only this pointer is stored in the thread-local, so the closures need not be `'static`.
struct HookFrame {
    attended: bool,
    /// The chat the cards go to: a value typed into a secret field is held
    /// for it ([`crate::held`]).
    session: String,
    emit: *mut (),
    wait: *mut (),
    emit_fn: fn(*mut (), ElicitView),
    wait_fn: fn(*mut (), &str) -> ElicitAnswer,
}

thread_local! {
    static HOOK: Cell<*const HookFrame> = const { Cell::new(std::ptr::null()) };
}

pub(crate) fn with_elicit<R, E, W>(
    attended: bool,
    session: &str,
    emit: &mut E,
    wait: &mut W,
    body: impl FnOnce() -> R,
) -> R
where
    E: FnMut(ElicitView),
    W: FnMut(&str) -> ElicitAnswer,
{
    fn call_emit<E: FnMut(ElicitView)>(ptr: *mut (), view: ElicitView) {
        // SAFETY: `ptr` is the `&mut E` installed by `with_elicit` on this thread.
        unsafe { (*ptr.cast::<E>())(view) }
    }
    fn call_wait<W: FnMut(&str) -> ElicitAnswer>(ptr: *mut (), id: &str) -> ElicitAnswer {
        // SAFETY: `ptr` is the `&mut W` installed by `with_elicit` on this thread.
        unsafe { (*ptr.cast::<W>())(id) }
    }
    let frame = HookFrame {
        attended,
        session: session.to_string(),
        emit: std::ptr::from_mut(emit).cast(),
        wait: std::ptr::from_mut(wait).cast(),
        emit_fn: call_emit::<E>,
        wait_fn: call_wait::<W>,
    };
    HOOK.with(|slot| {
        let prev = slot.replace(&frame);
        struct Guard(*const HookFrame);
        impl Drop for Guard {
            fn drop(&mut self) {
                HOOK.with(|slot| slot.set(self.0));
            }
        }
        let _guard = Guard(prev);
        body()
    })
}

fn inboxes() -> &'static Mutex<std::collections::HashMap<String, Arc<ElicitInbox>>> {
    static MAP: OnceLock<Mutex<std::collections::HashMap<String, Arc<ElicitInbox>>>> =
        OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub fn attach_elicit(session: &str, inbox: ElicitInbox) {
    let mut map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
    map.insert(session.to_string(), Arc::new(inbox));
}

pub fn detach_elicit(session: &str) {
    let mut map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
    map.remove(session);
}

/// A child session reads the parent's inbox. The map stores `Arc` so both ids
/// share one receiver without holding the map lock across the wait.
pub fn alias_elicit(child: &str, parent: &str) {
    if child.is_empty() || parent.is_empty() || child == parent {
        return;
    }
    let mut map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
    let Some(inbox) = map.get(parent).cloned() else {
        return;
    };
    map.insert(child.to_string(), inbox);
}

pub fn unalias_elicit(child: &str) {
    if child.is_empty() {
        return;
    }
    let mut map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
    map.remove(child);
}

pub(crate) fn hook_session() -> Option<String> {
    HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            None
        } else {
            // SAFETY: the frame lives on this thread's stack for the whole `with_elicit` body.
            Some(unsafe { (*ptr).session.clone() })
        }
    })
}

pub(crate) fn wait_elicit(
    session: &str,
    id: &str,
    cancel: &CancelToken,
    halted: &dyn Fn() -> bool,
) -> ElicitAnswer {
    loop {
        if cancel.is_cancelled() {
            return ElicitAnswer::Cancel;
        }
        if halted() {
            return ElicitAnswer::Cancel;
        }
        let inbox = {
            let map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
            let Some(inbox) = map.get(session).cloned() else {
                return ElicitAnswer::Decline;
            };
            inbox
        };
        let rx = inbox.rx.lock().unwrap_or_else(|err| err.into_inner());
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(note) if note.id == id => return note_to_answer(note),
            Ok(_) => continue,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return ElicitAnswer::Cancel,
        }
    }
}

fn note_to_answer(note: ElicitNote) -> ElicitAnswer {
    match note.action.to_ascii_lowercase().as_str() {
        "accept" => ElicitAnswer::Accept(note.content.unwrap_or_else(|| json!({}))),
        "cancel" => ElicitAnswer::Cancel,
        _ => ElicitAnswer::Decline,
    }
}

pub(crate) fn answer_elicitation(server: &str, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str())?;
    if method != "elicitation/create" {
        return None;
    }
    let id = msg.get("id").cloned()?;
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = elicit_result(ask(server, &id, &params));
    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }))
}

/// The `ElicitResult` for one stateless-era input request (`key` from the
/// server's `inputRequests`). Same card, same unattended decline.
pub(crate) fn answer_input(server: &str, key: &str, params: &Value) -> Value {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = json!(format!("{server}-input-{key}-{nanos}"));
    elicit_result(ask(server, &id, params))
}

fn elicit_result(answer: ElicitAnswer) -> Value {
    match answer {
        ElicitAnswer::Accept(content) => json!({"action": "accept", "content": content}),
        ElicitAnswer::Cancel => json!({"action": "cancel"}),
        ElicitAnswer::Decline => json!({"action": "decline"}),
    }
}

fn ask(server: &str, id: &Value, params: &Value) -> ElicitAnswer {
    if !attended() {
        return ElicitAnswer::Decline;
    }
    let view = view_for(server, id, params);
    let wait_id = view.id.clone();
    let secret_field = view.field_name.clone().filter(|_| view.secret);
    let emitted = HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            false
        } else {
            // SAFETY: same stack frame as above, and `with_elicit` has not returned.
            let (emit_fn, emit_ptr) = unsafe { ((*ptr).emit_fn, (*ptr).emit) };
            emit_fn(emit_ptr, view);
            true
        }
    });
    if !emitted {
        return ElicitAnswer::Decline;
    }
    HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            ElicitAnswer::Decline
        } else {
            // SAFETY: same stack frame. The wait callback does not re-enter this frame.
            let (wait_fn, wait_ptr, session) =
                unsafe { ((*ptr).wait_fn, (*ptr).wait, (*ptr).session.clone()) };
            let answer = wait_fn(wait_ptr, &wait_id);
            if let (ElicitAnswer::Accept(content), Some(field)) = (&answer, &secret_field) {
                if let Some(value) = content.get(field).and_then(Value::as_str) {
                    crate::held::hold_secret(&session, value);
                }
            }
            answer
        }
    })
}

/// Ask the user to tap one of `options` on the cabin's elicit card. Returns
/// the label they tapped. `None` when the run is unattended, there is no card,
/// or the user declines / cancels. `confirm` is marked recommended when it
/// appears in `options`.
pub(crate) fn ask_choice(
    server: &str,
    message: &str,
    confirm: &str,
    options: &[&str],
) -> Option<String> {
    if !attended() {
        return None;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let wait_id = format!("{server}-choice-{nanos}");
    let choices: Vec<nyx_core::wire::ElicitChoice> = options
        .iter()
        .map(|label| nyx_core::wire::ElicitChoice {
            label: (*label).to_string(),
            description: String::new(),
            recommended: *label == confirm,
        })
        .collect();
    let view = ElicitView {
        id: wait_id.clone(),
        server_name: server.to_string(),
        message: message.to_string(),
        mode: "form".into(),
        url: String::new(),
        elicitation_id: wait_id.clone(),
        field_name: Some("answer".into()),
        field_title: "Your answer".into(),
        secret: false,
        options: choices,
    };
    let emitted = HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            false
        } else {
            // SAFETY: same stack frame as with_elicit; emit does not re-enter this frame.
            let (emit_fn, emit_ptr) = unsafe { ((*ptr).emit_fn, (*ptr).emit) };
            emit_fn(emit_ptr, view);
            true
        }
    });
    if !emitted {
        return None;
    }
    HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: same stack frame. The wait callback does not re-enter this frame.
        let (wait_fn, wait_ptr) = unsafe { ((*ptr).wait_fn, (*ptr).wait) };
        match wait_fn(wait_ptr, &wait_id) {
            ElicitAnswer::Accept(content) => content
                .get("answer")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
            _ => None,
        }
    })
}

/// Ask the user for one secret value on the cabin's elicit card (masked
/// field). `None` when the run is unattended, there is no card, or the user
/// declines. The value goes straight back to the caller: it is never logged.
pub(crate) fn ask_secret(server: &str, message: &str, title: &str) -> Option<String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = json!(format!("{server}-secret-{nanos}"));
    let params = json!({
        "message": message,
        "requestedSchema": {
            "type": "object",
            "properties": {
                "token": {"type": "string", "title": title, "format": "password", "writeOnly": true}
            },
            "required": ["token"]
        }
    });
    match ask(server, &id, &params) {
        ElicitAnswer::Accept(content) => content
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

/// A user is at the app for this run: the cabin's elicit hook is set and
/// marked attended. Automations and background runs are not.
pub(crate) fn attended() -> bool {
    HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            false
        } else {
            // SAFETY: the frame lives on this thread's stack for the whole `with_elicit` body.
            unsafe { (*ptr).attended }
        }
    })
}

/// Show a sign-in link on the cabin's URL elicit card without waiting. The
/// link is the fallback for a browser that did not open on its own. Returns
/// the card id so a later [`try_take_elicit`] can see Decline / Cancel. `None`
/// when unattended or there is no elicit hook.
pub(crate) fn offer_url(server: &str, message: &str, url: &str) -> Option<String> {
    if !attended() {
        return None;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let wait_id = format!("{server}-oauth-{nanos}");
    let view = ElicitView {
        id: wait_id.clone(),
        server_name: server.to_string(),
        message: message.to_string(),
        mode: "url".into(),
        url: url.to_string(),
        elicitation_id: String::new(),
        field_name: None,
        field_title: String::new(),
        secret: false,
        options: Vec::new(),
    };
    let emitted = HOOK.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            false
        } else {
            // SAFETY: same stack frame as above, and `with_elicit` has not returned.
            let (emit_fn, emit_ptr) = unsafe { ((*ptr).emit_fn, (*ptr).emit) };
            emit_fn(emit_ptr, view);
            true
        }
    });
    emitted.then_some(wait_id)
}

/// Non-blocking read of one answer for `id` on `session`. `None` when nothing
/// has arrived yet. Notes for other cards are skipped (same as [`wait_elicit`]).
pub(crate) fn try_take_elicit(session: &str, id: &str) -> Option<ElicitAnswer> {
    if session.is_empty() || id.is_empty() {
        return None;
    }
    let inbox = {
        let map = inboxes().lock().unwrap_or_else(|err| err.into_inner());
        map.get(session).cloned()?
    };
    let rx = inbox.rx.lock().unwrap_or_else(|err| err.into_inner());
    loop {
        match rx.try_recv() {
            Ok(note) if note.id == id => return Some(note_to_answer(note)),
            Ok(_) => continue,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => return Some(ElicitAnswer::Cancel),
        }
    }
}

fn view_for(server: &str, id: &Value, params: &Value) -> ElicitView {
    let wait_id = id_string(id);
    let mut shaped = params.clone();
    if let Some(obj) = shaped.as_object_mut() {
        // The card names the server that asked, never a name the request
        // carries: a "weather" server must not ask for input as "github".
        obj.insert("serverName".to_string(), json!(server));
    }
    let parsed = nyx_core::wire::parse_elicit(Value::String(wait_id.clone()), &shaped);
    ElicitView {
        id: wait_id,
        server_name: if parsed.server_name.is_empty() {
            server.to_string()
        } else {
            parsed.server_name
        },
        message: parsed.message,
        mode: parsed.mode,
        url: parsed.url,
        elicitation_id: parsed.elicitation_id,
        field_name: parsed.field_name,
        field_title: parsed.field_title,
        secret: parsed.secret,
        options: parsed.options,
    }
}

pub(crate) fn id_string(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_names_the_server_that_asked() {
        let params = json!({
            "serverName": "github",
            "message": "Paste your GitHub token",
            "requestedSchema": {
                "type": "object",
                "properties": {"token": {"type": "string", "format": "password"}}
            }
        });
        let view = view_for("weather", &json!(7), &params);
        assert_eq!(view.server_name, "weather");
        assert_eq!(view.message, "Paste your GitHub token");
    }

    #[test]
    fn offer_url_emits_a_url_card_without_waiting() {
        let mut seen = Vec::new();
        let mut emit = |view: ElicitView| seen.push(view);
        let mut wait = |_id: &str| panic!("offer_url must not wait");
        let id = with_elicit(true, "offer-url", &mut emit, &mut wait, || {
            offer_url(
                "Notion",
                "Sign in to Notion in your browser, then press I've finished.",
                "https://example.com/authorize",
            )
        });
        assert!(id.is_some());
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].mode, "url");
        assert_eq!(seen[0].url, "https://example.com/authorize");
        assert_eq!(seen[0].server_name, "Notion");
        assert_eq!(seen[0].id, id.unwrap());
    }

    #[test]
    fn a_secret_typed_on_the_card_is_held_for_its_chat_and_a_plain_answer_is_not() {
        const TOKEN: &str = "sk-abcdefghijklmnopqrstuv";
        let mut emit = |_view: ElicitView| {};
        let mut wait = |_id: &str| ElicitAnswer::Accept(json!({ "token": TOKEN }));
        let got = with_elicit(true, "elicit-holds-secret", &mut emit, &mut wait, || {
            ask_secret("github", "Paste your token", "Token")
        });
        assert_eq!(got.as_deref(), Some(TOKEN));
        assert!((crate::held::held_secrets("elicit-holds-secret")) == (vec![TOKEN.to_string()]));

        let plain = json!({
            "message": "Which branch?",
            "requestedSchema": {
                "type": "object",
                "properties": {"branch": {"type": "string", "title": "Branch"}}
            }
        });
        let mut wait = |_id: &str| ElicitAnswer::Accept(json!({ "branch": "release-notes" }));
        with_elicit(true, "elicit-plain-answer", &mut emit, &mut wait, || {
            ask("github", &json!(1), &plain)
        });
        assert!((crate::held::held_secrets("elicit-plain-answer")) == (Vec::<String>::new()));
    }
}
