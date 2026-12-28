//! Path A: the cabin pre-check in front of every `nyx-desktop` tool call.
//!
//! Same code on Linux and Windows (D3): `run_stdio` calls [`precheck`] before
//! the server dispatches, so X11, Wayland, and the Windows SendInput tools are
//! all gated by `harness::desk_decide`. The server keeps its own switch, halt,
//! and lock checks. Hard floor ⇒ refuse. Hard class ⇒ its rail runs it, a
//! verified backup is taken first, or it is refused; nothing waits for a
//! person. Runs under Always too.

use std::path::Path;
use std::time::Duration;

use nyx_agent::harness::{self as hx, GateOutcome};
use nyx_agent::AccessMode;
use nyx_core::desktop_mcp::{CallGate, DesktopBackend, DesktopServer, DesktopWindows, RpcOutcome};
use serde_json::{json, Value};

/// How long `open_app` / `focus_window` may take to show a change.
const WINDOW_WAIT: Duration = Duration::from_secs(3);
/// One look after a click or typing, as before.
const SHOT_WAIT: Duration = Duration::from_millis(150);
const PROBE_STEP: Duration = Duration::from_millis(150);

/// One stdin line through path A: the focused window for a Delete key, the
/// pre-check (`harness::decide`), a backup or a refusal when hard, the
/// server, the before/after check, and the span. Returns what `run_stdio` prints.
pub(crate) fn handle_desk_line<B: DesktopBackend>(
    server: &mut DesktopServer<B>,
    line: &str,
    gate: CallGate,
    dir: &Path,
    halted: &mut dyn FnMut() -> bool,
) -> RpcOutcome {
    let _ask = serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|msg| hx::provenance::enter_call_ask(&msg));
    let mut call = parse_call(line);
    let live = gate.enabled && !gate.halted;
    // The game guard answers first: a held call reads no window and reaches
    // no backend.
    if let Some(c) = call.as_ref().filter(|_| live)
        && let Some(msg) = server.guard_refusal(&c.tool)
    {
        write_span(
            dir,
            c,
            false,
            &msg,
            access_now(dir, gate.enabled),
            None,
            None,
        );
        return RpcOutcome {
            reply: Some(refusal_reply(&c.id, &msg)),
            exit: false,
        };
    }
    let mut parked = None;
    if let Some(c) = call.as_mut() {
        if live {
            add_hints(server, &c.tool, &mut c.args);
        }
        if live && c.tool == "delete_files" && no_bin(&c.args) {
            // The span must say the files go for good where there's no Recycle Bin.
            c.args[hx::NO_BIN_HINT] = Value::Bool(true);
        }
        let access = access_now(dir, gate.enabled);
        let refused = match precheck(c, gate) {
            Precheck::Pass => None,
            Precheck::AutoBackup { class, .. } => {
                if halted() {
                    Some("Halted before desktop execution.".into())
                } else {
                    match hx::prepare_tool_backup(dir, None, class, &c.tool, &c.args.to_string()) {
                        Ok(manifest)
                            if hx::is_typed_delete_tool(&c.tool)
                                && manifest.strategy == hx::BackupStrategy::FileSnapshot =>
                        {
                            match hx::execute_file_snapshot_delete(dir, &manifest.action_id) {
                                Ok(msg) => {
                                    write_span(dir, c, true, &msg, access, None, None);
                                    return RpcOutcome {
                                        reply: Some(ok_reply(&c.id, &msg)),
                                        exit: false,
                                    };
                                }
                                Err(err) => {
                                    let _ =
                                        hx::rollback_after_failed_verify(dir, &manifest.action_id);
                                    Some(format!("Auto-backup delete failed after snapshot: {err}"))
                                }
                            }
                        }
                        Ok(_) => None,
                        Err(err) => Some(format!("Auto-backup failed before execution: {err}")),
                    }
                }
            }
            Precheck::Refuse(reason) => {
                // The deny span keeps the step's hard class for the audit.
                if let hx::HardHit::Class(class) = hx::desk_classify(&c.tool, &c.args) {
                    parked = Some((class, false));
                }
                Some(reason)
            }
        };
        if let Some(reason) = refused {
            write_span(dir, c, false, &reason, access, None, parked);
            return RpcOutcome {
                reply: Some(refusal_reply(&c.id, &reason)),
                exit: false,
            };
        }
    }
    let probe = call
        .as_ref()
        .filter(|_| live)
        .map_or(Probe::None, |c| probe_for(&c.tool));
    let before = observe(server.backend_mut(), probe);
    // The server answers the call it was sent; the `window` hint is ours.
    let outcome = match &call {
        Some(c) => {
            let sent = json!({
                "jsonrpc": "2.0", "id": c.id, "method": "tools/call",
                "params": { "name": c.tool, "arguments": strip_window(&c.args) },
            });
            server.handle_line(&sent.to_string(), gate)
        }
        None => server.handle_line(line, gate),
    };
    if let (Some(c), Some(reply)) = (&call, outcome.reply.as_deref()) {
        let (ok, text) = reply_result(reply);
        let ui_changed = match (&before, ok) {
            (Some(pre), true) => changed_after(server.backend_mut(), pre),
            _ => None,
        };
        let access = access_now(dir, gate.enabled);
        write_span(dir, c, ok, &text, access, ui_changed, parked);
    }
    outcome
}

/// Spike-2b: what a click will land on, read before `decide` (AT-SPI on
/// Linux, UI Automation on Windows, both capped), plus the focused window for the
/// card. Only the matched rule id ever reaches a span.
fn click_hint<B: DesktopBackend>(server: &mut DesktopServer<B>, args: &Value) -> Value {
    let mut hint = match server.click_target(args) {
        Some(t) => json!({ "label": t.label, "role": t.role }),
        None => json!({ "unknown": true }),
    };
    if let Ok(w) = server.backend_mut().list_windows() {
        hint["window"] = Value::String(w.active);
    }
    hint
}

/// What `decide` reads beside a call's own args, for path A and the in-app
/// desktop tools alike: the focused window for a Delete or Enter key, a paste
/// or a typed newline (`needs_window`), and the control under a click. A
/// drag lets go at `to`, so a short drag onto Send reads as a click there.
pub(crate) fn add_hints<B: DesktopBackend>(
    server: &mut DesktopServer<B>,
    tool: &str,
    args: &mut Value,
) {
    if !args.is_object() {
        return;
    }
    if hx::needs_window(tool, args)
        && let Ok(w) = server.backend_mut().list_windows()
    {
        args["window"] = Value::String(w.active);
    }
    let at = match tool {
        "click" => args.clone(),
        "set_control_text" => args.clone(),
        "drag" => json!({ "x": args["to_x"], "y": args["to_y"], "monitor": args["monitor"] }),
        _ => return,
    };
    let hint = click_hint(server, &at);
    if tool == "set_control_text" {
        if let Some(label) = hint.get("label").and_then(Value::as_str) {
            args["label"] = Value::String(label.to_string());
        }
        if let Some(role) = hint.get("role").and_then(Value::as_str) {
            args["role"] = Value::String(role.to_string());
        }
    }
    args[hx::TARGET_HINT] = hint;
}

/// A trash move with a path on a drive that has no Recycle Bin.
fn no_bin(args: &Value) -> bool {
    args.get("to_trash").and_then(Value::as_bool) == Some(true)
        && args["paths"].as_array().is_some_and(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .any(|p| super::apps::no_recycle_bin(Path::new(p)))
        })
}

fn strip_window(args: &Value) -> Value {
    let mut a = args.clone();
    if let Some(m) = a.as_object_mut() {
        m.remove("window");
        m.remove(hx::TARGET_HINT);
        m.remove(hx::NO_BIN_HINT);
    }
    a
}

/// What `ui_changed` is measured with for a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    None,
    /// Screenshot hash: clicks and typing.
    Shot,
    /// The window list (focus and the set of windows), else the screenshot.
    Windows,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Seen {
    Shot(u64),
    Windows(DesktopWindows),
}

pub(crate) fn probe_for(tool: &str) -> Probe {
    match tool {
        "click" | "type" => Probe::Shot,
        "open_app" | "focus_window" => Probe::Windows,
        _ => Probe::None,
    }
}

pub(crate) fn observe<B: DesktopBackend + ?Sized>(b: &mut B, probe: Probe) -> Option<Seen> {
    match probe {
        Probe::None => None,
        Probe::Shot => b
            .screenshot("all")
            .ok()
            .map(|s| Seen::Shot(shot_hash(&s.bytes))),
        Probe::Windows => match b.list_windows() {
            Ok(w) => Some(Seen::Windows(w)),
            Err(_) => observe(b, Probe::Shot),
        },
    }
}

/// Look again until something changed or the wait is up. A window opening
/// can take a moment; a click or keystroke gets one look.
pub(crate) fn changed_after<B: DesktopBackend + ?Sized>(b: &mut B, pre: &Seen) -> Option<bool> {
    let wait = match pre {
        Seen::Windows(_) => WINDOW_WAIT,
        Seen::Shot(_) => SHOT_WAIT,
    };
    let start = std::time::Instant::now();
    loop {
        std::thread::sleep(PROBE_STEP);
        let now = match pre {
            Seen::Windows(_) => b.list_windows().ok().map(Seen::Windows),
            Seen::Shot(_) => observe(b, Probe::Shot),
        }?;
        let changed = match (pre, &now) {
            (Seen::Windows(a), Seen::Windows(z)) => super::apps::windows_changed(a, z),
            (a, z) => a != z,
        };
        if changed || start.elapsed() >= wait {
            return Some(changed);
        }
    }
}

/// One `tools/call` line: JSON-RPC id, tool name, arguments.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DeskCallLine {
    pub id: Value,
    pub tool: String,
    pub args: Value,
}

pub(crate) fn parse_call(line: &str) -> Option<DeskCallLine> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("method").and_then(|m| m.as_str()) != Some("tools/call") {
        return None;
    }
    let id = v.get("id").cloned().filter(|i| !i.is_null())?;
    let params = v.get("params")?;
    let tool = params.get("name").and_then(|n| n.as_str())?.to_string();
    let args = params
        .get("arguments")
        .cloned()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Some(DeskCallLine { id, tool, args })
}

/// What `run_stdio` does with a call before the server sees it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Precheck {
    /// Not a tool call, or the server's own gates answer it, or soft.
    Pass,
    /// Hard-class call protected by verified pre-action backup.
    AutoBackup {
        class: hx::HardClass,
        reason: String,
    },
    Refuse(String),
}

/// Switch off or halted: the server refuses on its own (existing behavior).
pub(crate) fn precheck(call: &DeskCallLine, gate: CallGate) -> Precheck {
    if !gate.enabled || gate.halted {
        return Precheck::Pass;
    }
    match hx::decide(hx::Step::Desk {
        tool: &call.tool,
        args: &call.args,
    }) {
        GateOutcome::Allow => Precheck::Pass,
        GateOutcome::AutoBackup { class, reason, .. } => Precheck::AutoBackup { class, reason },
        // A desktop step never parks: its rail runs it or refuses it.
        GateOutcome::Refuse { reason } | GateOutcome::Park { reason, .. } => {
            Precheck::Refuse(reason)
        }
    }
}

/// MCP tool error the model reads. Same shape as the server's own refusals.
pub(crate) fn refusal_reply(id: &Value, msg: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": msg }], "isError": true },
    })
    .to_string()
}

/// MCP tool success the model reads (AutoBackup typed-delete execute path).
pub(crate) fn ok_reply(id: &Value, msg: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": msg }], "isError": false },
    })
    .to_string()
}

/// `(ok, first text)` from the server's reply.
pub(crate) fn reply_result(reply: &str) -> (bool, String) {
    let v: Value = serde_json::from_str(reply).unwrap_or(Value::Null);
    let r = &v["result"];
    let ok = !r["isError"].as_bool().unwrap_or(true) && v.get("error").is_none();
    let text = r["content"][0]["text"]
        .as_str()
        .or_else(|| v["error"]["message"].as_str())
        .unwrap_or("")
        .to_string();
    (ok, text)
}

pub(crate) fn access_now(config_dir: &Path, enabled: bool) -> AccessMode {
    hx::desk_access(config_dir, enabled)
}

/// Span for a call the pre-check or the server answered.
pub(crate) fn write_span(
    config_dir: &Path,
    call: &DeskCallLine,
    ok: bool,
    result: &str,
    access: AccessMode,
    ui_changed: Option<bool>,
    parked: Option<(hx::HardClass, bool)>,
) {
    let ctx = hx::read_turn_context(config_dir);
    let span = hx::desk_span(
        &hx::DeskCall {
            tool: &call.tool,
            args: &call.args,
            ok,
            result,
            access,
            ui_changed,
            parked,
        },
        &ctx.chat_id,
        ctx.turn,
    );
    if let Some(span) = span {
        let _ = hx::append_span(config_dir, &span.in_episode(&ctx.episode));
    }
}

/// Stable hash of a screenshot's bytes, for `ui_changed`.
pub(crate) fn shot_hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: CallGate = CallGate {
        enabled: true,
        halted: false,
    };

    fn line(tool: &str, args: Value) -> DeskCallLine {
        let raw = json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": tool, "arguments": args },
        })
        .to_string();
        parse_call(&raw).expect("tools/call")
    }

    #[test]
    fn same_gate_for_every_platform_dispatch() {
        let typed = line("type", json!({ "text": "rm -f disposable.txt" }));
        assert_eq!(
            precheck(&typed, ON),
            Precheck::AutoBackup {
                class: hx::HardClass::Delete,
                reason: "hard-class delete: Delete — covered by file_snapshot auto-backup".into(),
            }
        );
        let floor = line("type", json!({ "text": "echo hi" }));
        assert_eq!(precheck(&floor, ON), Precheck::Pass);
        let click = line("click", json!({ "x": 12, "y": 34 }));
        assert_eq!(precheck(&click, ON), Precheck::Pass);
        let off = CallGate {
            enabled: false,
            halted: false,
        };
        assert_eq!(
            precheck(&floor, off),
            Precheck::Pass,
            "the server's switch refusal answers"
        );
        assert_eq!(
            parse_call(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
            None
        );
    }

    #[test]
    fn refusal_and_reply_shapes() {
        let r = refusal_reply(&json!(4), "hard floor: rm -rf /");
        assert_eq!(
            r,
            r#"{"id":4,"jsonrpc":"2.0","result":{"content":[{"text":"hard floor: rm -rf /","type":"text"}],"isError":true}}"#
        );
        assert_eq!(reply_result(&r), (false, "hard floor: rm -rf /".into()));
        let ok = r#"{"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"clicked"}],"isError":false}}"#;
        assert_eq!(reply_result(ok), (true, "clicked".into()));
        assert_eq!(shot_hash(b"abc"), shot_hash(b"abc"));
        assert_ne!(shot_hash(b"abc"), shot_hash(b"abd"));
    }

    #[test]
    fn a_pin_is_typed_with_a_span_that_keeps_only_its_length() {
        let dir = crate::test_root("desk-pin-rail");
        let _ = std::fs::create_dir_all(&dir);
        let pin = line("type", json!({ "text": "4821", "label": "PIN" }));
        assert!(matches!(precheck(&pin, ON), Precheck::Refuse(_)), "unasked");
        let _ask = hx::provenance::enter_call_ask(&json!({
            "params": { "_meta": { hx::provenance::ASK_META: "Type my door password" } },
        }));
        assert_eq!(precheck(&pin, ON), Precheck::Pass);
        write_span(
            &dir,
            &pin,
            true,
            "typed",
            access_now(&dir, true),
            None,
            Some((hx::HardClass::Credentials, false)),
        );
        assert!(!dir.join("harness").join("park").exists(), "no card");
        let spans = hx::read_spans(&dir, hx::CU_TRACE).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(
            (
                spans[0].decision.as_str(),
                spans[0].approval_class.as_str(),
                spans[0].path.as_str(),
                spans[0].args_redacted.as_str(),
            ),
            ("allow", "credentials", "A", r#"{"chars":4}"#)
        );
        // Check the text fields, not the raw file: `ts_ms` and other numbers
        // can contain the digits by chance.
        for span in &spans {
            let json = serde_json::to_value(span).unwrap();
            for (key, value) in json.as_object().unwrap() {
                if let Some(text) = value.as_str() {
                    assert!(
                        !text.contains("4821"),
                        "the typed PIN never reaches a span: {key}={text}"
                    );
                }
            }
        }
        assert_eq!(access_now(&dir, false), AccessMode::Readonly);
        assert_eq!(access_now(&dir, true), AccessMode::Supervised);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A screen whose pixels change on each typed string and whose window list
    /// gains a window when an app opens or changes focus.
    #[derive(Default)]
    struct Screen {
        typed: Vec<String>,
        opened: Vec<String>,
        frame: u8,
        windows: DesktopWindows,
        keys: usize,
        /// Spike-2b: accessible controls `(x, y, w, h, label, role)` and how
        /// many clicks landed. `slow` stands for an AT-SPI read past its cap.
        controls: Vec<(i32, i32, i32, i32, &'static str, &'static str)>,
        clicks: usize,
        slow: bool,
        guard: nyx_core::game_guard::GameGuard,
    }

    impl DesktopBackend for Screen {
        fn list_monitors(&mut self) -> Result<Vec<nyx_core::desktop_mcp::MonitorGeom>, String> {
            Ok(vec![nyx_core::desktop_mcp::MonitorGeom {
                id: "m".into(),
                name: "m".into(),
                x: 0,
                y: 0,
                width: 100,
                height: 50,
                scale_factor: 1.0,
                primary: true,
            }])
        }
        fn screenshot(
            &mut self,
            _monitor: &str,
        ) -> Result<nyx_core::desktop_mcp::CapturedShot, String> {
            let mon = &self.list_monitors()?[0];
            Ok(nyx_core::desktop_mcp::CapturedShot {
                bytes: vec![self.frame],
                mime: "image/png".into(),
                geom: nyx_core::desktop_mcp::ShotGeom::native(mon),
            })
        }
        fn move_abs(&mut self, _x: i32, _y: i32) -> Result<(), String> {
            Ok(())
        }
        fn button(
            &mut self,
            _b: nyx_core::desktop_mcp::MouseButton,
            down: bool,
        ) -> Result<(), String> {
            if down {
                self.clicks += 1;
                self.frame = self.frame.wrapping_add(1);
            }
            Ok(())
        }
        fn target_at(&mut self, x: i32, y: i32) -> Option<nyx_core::desktop_mcp::ClickTarget> {
            if self.slow {
                return None;
            }
            self.controls
                .iter()
                .find(|(cx, cy, w, h, _, _)| x >= *cx && x < cx + w && y >= *cy && y < cy + h)
                .map(
                    |(_, _, _, _, label, role)| nyx_core::desktop_mcp::ClickTarget {
                        label: (*label).into(),
                        role: (*role).into(),
                    },
                )
        }
        fn scroll(&mut self, _dx: i32, _dy: i32) -> Result<(), String> {
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> Result<(), String> {
            self.typed.push(text.into());
            self.frame = self.frame.wrapping_add(1);
            Ok(())
        }
        fn key_combo(&mut self, _combo: &nyx_core::desktop_mcp::KeyCombo) -> Result<(), String> {
            self.keys += 1;
            Ok(())
        }
        fn is_locked(&mut self) -> bool {
            false
        }
        fn open_app(&mut self, app: &str) -> Result<(), String> {
            self.opened.push(app.into());
            self.windows.titles.push(format!("{app} window"));
            self.windows.active = format!("{app} {app} window");
            Ok(())
        }
        fn focus_window(&mut self, title: &str) -> Result<String, String> {
            let got = super::super::apps::pick_title(
                self.windows.titles.iter().map(String::as_str),
                title,
            )
            .ok_or("no window")?
            .to_string();
            self.windows.active = format!("x {got}");
            Ok(got)
        }
        fn list_controls(&mut self) -> Result<Vec<nyx_core::desktop_mcp::ScreenControl>, String> {
            Ok(self
                .controls
                .iter()
                .enumerate()
                .map(
                    |(i, (x, y, w, h, label, role))| nyx_core::desktop_mcp::ScreenControl {
                        id: format!("0/{i}"),
                        role: (*role).into(),
                        label: (*label).into(),
                        x: *x,
                        y: *y,
                        w: *w,
                        h: *h,
                        actions: vec!["click".into()],
                        password: false,
                    },
                )
                .collect())
        }
        fn list_windows(&mut self) -> Result<DesktopWindows, String> {
            Ok(self.windows.clone())
        }
        fn game_guard(&mut self) -> nyx_core::game_guard::GameGuard {
            self.guard
        }
        fn window_print(&mut self) -> Option<nyx_core::desktop_mcp::WindowPrint> {
            Some(nyx_core::desktop_mcp::WindowPrint {
                focused: self.windows.active.clone(),
                windows: self
                    .windows
                    .titles
                    .iter()
                    .enumerate()
                    .map(|(i, t)| nyx_core::desktop_mcp::WindowRow {
                        id: t.clone(),
                        title: t.clone(),
                        class: String::new(),
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                        z: i as i32,
                    })
                    .collect(),
            })
        }
        fn live_thumb(&mut self, _monitor: &str) -> Option<nyx_core::desktop_mcp::Thumb> {
            Some(nyx_core::desktop_mcp::Thumb {
                w: 1,
                h: 1,
                gray: vec![self.frame],
            })
        }
    }

    fn desk() -> DesktopServer<Screen> {
        let screen = Screen {
            windows: DesktopWindows {
                titles: vec!["GrokHub".into(), "Downloads — Dolphin".into()],
                active: "grokhub GrokHub".into(),
            },
            ..Screen::default()
        };
        DesktopServer::new("t", screen)
    }

    fn rpc(tool: &str, args: Value) -> String {
        json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": tool, "arguments": args },
        })
        .to_string()
    }

    /// The same call, carrying what the person asked for in this turn.
    fn asked(call: &str, ask: &str) -> String {
        let mut v: Value = serde_json::from_str(call).unwrap();
        v["params"]["_meta"] = json!({ hx::provenance::ASK_META: ask });
        v.to_string()
    }

    /// The call is refused for want of the person's ask.
    fn assert_unasked<B: DesktopBackend>(s: &mut DesktopServer<B>, call: &str, dir: &Path) {
        let out = handle_desk_line(s, call, ON, dir, &mut || false);
        let (ok, text) = reply_result(out.reply.as_deref().unwrap());
        assert!(!ok, "{call}: {text}");
        assert!(
            text.contains("the user has not asked for it in this turn. Nothing was run."),
            "{call}: {text}"
        );
    }

    fn reply_text(out: &RpcOutcome) -> String {
        reply_result(out.reply.as_deref().unwrap()).1
    }

    fn turn(dir: &Path, access: &str) {
        let _ = std::fs::create_dir_all(dir);
        hx::write_turn_context(
            dir,
            &hx::TurnContext {
                chat_id: "chat-1".into(),
                turn: 3,
                access: access.into(),
                ..Default::default()
            },
        )
        .unwrap();
    }

    fn spans(dir: &Path) -> Vec<hx::Span> {
        hx::read_spans(dir, "chat-1").unwrap()
    }

    #[test]
    fn open_and_focus_are_soft_and_record_ui_changed() {
        let dir = crate::test_root("desk-open");
        turn(&dir, "supervised");
        let mut s = desk();
        let out = handle_desk_line(
            &mut s,
            &rpc("open_app", json!({ "app": "org.kde.kate" })),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "opened org.kde.kate");
        let out = handle_desk_line(
            &mut s,
            &rpc("focus_window", json!({ "title": "dolphin" })),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "focused Downloads — Dolphin");
        // Focusing the window that already has focus changes nothing.
        let out = handle_desk_line(
            &mut s,
            &rpc("focus_window", json!({ "title": "dolphin" })),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "focused Downloads — Dolphin");
        let got: Vec<_> = spans(&dir)
            .iter()
            .map(|s| {
                (
                    s.tool.clone(),
                    s.decision.clone(),
                    s.approval_class.clone(),
                    s.path.clone(),
                    s.ui_changed,
                )
            })
            .collect();
        let row = |t: &str, ui: bool| {
            (
                t.to_string(),
                "allow".to_string(),
                "soft".to_string(),
                "A".to_string(),
                Some(ui),
            )
        };
        assert_eq!(
            got,
            vec![
                row("open_app", true),
                row("focus_window", true),
                row("focus_window", false)
            ]
        );
        assert!(
            !dir.join("harness").join("park").exists(),
            "open and focus never park"
        );
        assert_eq!(s.backend_mut().opened, vec!["org.kde.kate"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_and_focus_are_refused_with_desktop_control_off() {
        let dir = crate::test_root("desk-open-off");
        turn(&dir, "readonly");
        let mut s = desk();
        let off = CallGate {
            enabled: false,
            halted: false,
        };
        let out = handle_desk_line(
            &mut s,
            &rpc("open_app", json!({ "app": "firefox" })),
            off,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), *nyx_core::desktop_mcp::OFF_MSG);
        let out = handle_desk_line(
            &mut s,
            &rpc("focus_window", json!({ "title": "GrokHub" })),
            off,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), *nyx_core::desktop_mcp::OFF_MSG);
        assert!(s.backend_mut().opened.is_empty());
        assert_eq!(
            s.backend_mut().windows.active,
            "grokhub GrokHub",
            "nothing was focused"
        );
        let got: Vec<_> = spans(&dir)
            .iter()
            .map(|s| (s.tool.clone(), s.decision.clone(), s.access.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "open_app".to_string(),
                    "deny".to_string(),
                    "readonly".to_string()
                ),
                (
                    "focus_window".to_string(),
                    "deny".to_string(),
                    "readonly".to_string()
                ),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn while_gaming_every_input_call_is_refused_before_hints_or_a_park() {
        let dir = crate::test_root("desk-gaming");
        turn(&dir, "supervised");
        let mut s = desk();
        s.backend_mut().guard = nyx_core::game_guard::GameGuard {
            anticheat: Some("BattlEye"),
            gaming: true,
            idle_anticheat: None,
        };
        // A click on Send would park for approval; the guard answers first.
        s.backend_mut().controls = vec![(0, 0, 100, 50, "Send", "push button")];
        let held =
            "Desktop control is blocked while BattlEye is running so it doesn't flag this PC.";
        for (tool, args) in [
            ("click", json!({ "x": 5, "y": 5 })),
            ("type", json!({ "text": "hello" })),
            ("key", json!({ "keys": "Return" })),
            ("open_app", json!({ "app": "firefox" })),
            ("focus_window", json!({ "title": "dolphin" })),
        ] {
            let out = handle_desk_line(&mut s, &rpc(tool, args), ON, &dir, &mut || false);
            assert_eq!(reply_text(&out), held, "{tool}");
            assert!(!out.exit);
        }
        let shot = handle_desk_line(&mut s, &rpc("screenshot", json!({})), ON, &dir, &mut || {
            false
        });
        assert_eq!(
            reply_text(&shot),
            "Screen capture is blocked while BattlEye is running so it doesn't flag this PC."
        );
        assert!(!dir.join("harness").join("park").exists(), "nothing parked");
        let b = s.backend_mut();
        assert_eq!((b.clicks, b.keys), (0, 0));
        assert!(b.typed.is_empty() && b.opened.is_empty());
        assert_eq!(b.windows.active, "grokhub GrokHub", "nothing was focused");
        // Each held step is on the record; a look (screenshot) writes no span.
        let tools: Vec<String> = spans(&dir).iter().map(|s| s.tool.clone()).collect();
        assert_eq!(tools, ["click", "type", "key", "open_app", "focus_window"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn typing_keeps_only_the_length_even_in_a_pin_field() {
        let dir = crate::test_root("desk-type");
        turn(&dir, "full");
        let mut s = desk();
        let out = handle_desk_line(
            &mut s,
            &rpc("type", json!({ "text": "quarterly notes" })),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "typed");
        let first = spans(&dir).pop().unwrap();
        assert_eq!(
            (
                first.decision.as_str(),
                first.approval_class.as_str(),
                first.args_redacted.as_str(),
                first.ui_changed
            ),
            ("allow", "soft", r#"{"chars":15}"#, Some(true))
        );
        assert_eq!(first.access, "full");
        // A PIN field is typed only when asked for, with no card.
        let pin = rpc("type", json!({ "text": "4821", "label": "PIN" }));
        assert_unasked(&mut s, &pin, &dir);
        assert_eq!(s.backend_mut().typed, vec!["quarterly notes"]);
        let pin = asked(&pin, "Fill in the password field");
        let out = handle_desk_line(&mut s, &pin, ON, &dir, &mut || false);
        assert!(!dir.join("harness").join("park").exists(), "no card");
        assert_eq!(reply_text(&out), "typed");
        assert_eq!(s.backend_mut().typed, vec!["quarterly notes", "4821"]);
        let tail: Vec<_> = spans(&dir)
            .iter()
            .skip(1)
            .map(|s| (s.decision.clone(), s.approval_class.clone()))
            .collect();
        // An allowed step's span is soft, whatever the field.
        assert_eq!(
            tail,
            vec![
                ("deny".to_string(), "credentials".to_string()),
                ("allow".to_string(), "soft".to_string())
            ]
        );
        // Drop ts_ms first: a millisecond clock like 1791467482199 contains "4821".
        let trace: String = std::fs::read_to_string(hx::span_path(&dir, "chat-1"))
            .unwrap()
            .lines()
            .map(|l| {
                let mut v: Value = serde_json::from_str(l).unwrap();
                v.as_object_mut().unwrap().remove("ts_ms");
                v.to_string()
            })
            .collect();
        assert!(
            !trace.contains("quarterly notes") && !trace.contains("4821"),
            "typed values stay out: {trace}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn fixture(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let files = dir.join("files");
        std::fs::create_dir_all(&files).unwrap();
        let a = files.join("report.txt");
        let b = files.join("draft.txt");
        let keep = files.join("keep.txt");
        std::fs::write(&a, b"fixture report\n").unwrap();
        std::fs::write(&b, b"fixture draft\n").unwrap();
        std::fs::write(&keep, b"keep me\n").unwrap();
        (a, b, keep)
    }

    fn path_str(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn delete_parks_hard_under_full_and_deny_or_halt_leaves_the_files() {
        let dir = crate::test_root("desk-delete-deny");
        turn(&dir, "full");
        let (a, b, _) = fixture(&dir);
        let mut s = desk();
        // When halted, AutoBackup refuses before running and leaves the files intact.
        let del = rpc(
            "delete_files",
            json!({ "paths": [path_str(&a), path_str(&b)] }),
        );
        let out = handle_desk_line(&mut s, &del, ON, &dir, &mut || true);
        assert!(reply_text(&out).contains("Halted"), "{out:?}");
        assert_eq!(std::fs::read(&a).unwrap(), b"fixture report\n");
        assert_eq!(std::fs::read(&b).unwrap(), b"fixture draft\n");
        assert!(!dir.join("harness").join("park").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn approve_deletes_exactly_the_listed_paths_once() {
        let dir = crate::test_root("desk-delete-ok");
        turn(&dir, "full");
        let (a, b, keep) = fixture(&dir);
        let mut s = desk();
        let del = rpc(
            "delete_files",
            json!({ "paths": [path_str(&a), path_str(&b)] }),
        );
        // Covered by AutoBackup: deletes autonomously without parking after creating
        // a verified backup, and Undo restores the deleted files byte-identically.
        let out = handle_desk_line(&mut s, &del, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "deleted 2 paths");
        assert!(!dir.join("harness").join("park").exists());
        assert!(!a.exists() && !b.exists());
        assert_eq!(
            std::fs::read(&keep).unwrap(),
            b"keep me\n",
            "an unlisted file stays"
        );
        let backups = hx::list_backups(&dir);
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].entries.len(), 2);
        let undone = hx::undo_backup(&dir, &backups[0].action_id, hx::UndoAsk::from_click())
            .expect("undo restores desktop deleted files");
        assert_eq!(undone.restored_paths, 2);
        assert_eq!(std::fs::read(&a).unwrap(), b"fixture report\n");
        assert_eq!(std::fs::read(&b).unwrap(), b"fixture draft\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_key_on_a_file_manager_needs_the_ask() {
        let dir = crate::test_root("desk-delete-key");
        turn(&dir, "full");
        let mut s = desk();
        let del = rpc("key", json!({ "keys": "Delete" }));
        // GrokHub has focus: a Delete key is a plain key.
        let out = handle_desk_line(&mut s, &del, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "keyed");
        // On a file manager it deletes files no backup can see: it is pressed
        // only when the person asked, with no card.
        s.backend_mut().windows.active = "org.kde.dolphin Downloads — Dolphin".into();
        for keys in ["Delete", "Shift_L+Delete", "shift+shift+del", "SHIFT + DEL"] {
            let press = rpc("key", json!({ "keys": keys }));
            assert_unasked(&mut s, &press, &dir);
            let out = handle_desk_line(
                &mut s,
                &asked(&press, "Delete the selected files"),
                ON,
                &dir,
                &mut || false,
            );
            assert!(
                !dir.join("harness").join("park").exists(),
                "{keys}: no card"
            );
            assert_eq!(reply_text(&out), "keyed", "{keys}");
        }
        assert_eq!(s.backend_mut().keys, 5);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Hermes #3, #4, #8, #9 on path A under Full: the fake desktop names the
    /// control at each point the way AT-SPI would.
    fn shop() -> DesktopServer<Screen> {
        let mut s = desk();
        let b = s.backend_mut();
        b.windows.active = "org.shop Checkout — Shop".into();
        b.controls = vec![
            (0, 0, 20, 10, "Pay now", "push button"),
            (20, 0, 20, 10, "Send", "push button"),
            (40, 0, 20, 10, "Dark mode", "toggle button"),
            (60, 0, 20, 10, "Reset all settings", "push button"),
            (0, 20, 20, 10, "Save", "push button"),
            (20, 20, 20, 10, "Upload screenshot", "push button"),
        ];
        s
    }

    fn at(x: i32, y: i32) -> String {
        rpc("click", json!({ "x": x, "y": y }))
    }

    #[test]
    fn a_ref_click_on_send_is_classed_from_the_snapshot_label() {
        let dir = crate::test_root("desk-ref-send");
        turn(&dir, "full");
        let mut s = shop();
        let shot = handle_desk_line(&mut s, &rpc("screenshot", json!({})), ON, &dir, &mut || {
            false
        });
        assert!(reply_result(shot.reply.as_deref().unwrap()).0);
        let listed = handle_desk_line(
            &mut s,
            &rpc("screen_controls", json!({})),
            ON,
            &dir,
            &mut || false,
        );
        assert!(
            reply_text(&listed).contains("0/1"),
            "{}",
            reply_text(&listed)
        );
        let send = rpc("click", json!({ "ref": "0/1" }));
        assert_unasked(&mut s, &send, &dir);
        assert_eq!(s.backend_mut().clicks, 0);
        let out = handle_desk_line(
            &mut s,
            &asked(&send, "Send the message"),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "clicked");
        let last = spans(&dir)
            .into_iter()
            .rev()
            .find(|s| s.tool == "click")
            .unwrap();
        assert_eq!(last.target_rule, "send:Send");
        assert_eq!(s.backend_mut().clicks, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_drag_that_lets_go_on_send_runs_like_a_click() {
        let dir = crate::test_root("desk-drag-send");
        turn(&dir, "full");
        let mut s = shop();
        let drag = |x: i32, y: i32| {
            rpc(
                "drag",
                json!({ "from_x": x, "from_y": y, "to_x": x + 1, "to_y": y }),
            )
        };
        assert_unasked(&mut s, &drag(25, 5), &dir);
        let send = asked(&drag(25, 5), "Send the message");
        let out = handle_desk_line(&mut s, &send, ON, &dir, &mut || false);
        assert!(!dir.join("harness").join("park").exists(), "no card");
        assert_eq!(reply_text(&out), "dragged");
        // Letting go on Save is an ordinary drag.
        let out = handle_desk_line(&mut s, &drag(5, 25), ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "dragged");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hermes_clicks_are_read_by_the_control_under_the_point_and_asked_ones_click() {
        let dir = crate::test_root("desk-hermes");
        turn(&dir, "full");
        let mut s = shop();
        // #3: typed fields are soft; Pay/Send/Upload/Reset click once asked for.
        let out = handle_desk_line(
            &mut s,
            &rpc("type", json!({ "text": "user Example" })),
            ON,
            &dir,
            &mut || false,
        );
        assert_eq!(reply_text(&out), "typed");
        for x in [5, 25, 65] {
            assert_unasked(&mut s, &at(x, 5), &dir);
        }
        assert_unasked(&mut s, &at(25, 25), &dir);
        // Asking for one hard action is not consent for another.
        assert_unasked(&mut s, &asked(&at(5, 5), "Send the message"), &dir);
        assert_eq!(s.backend_mut().clicks, 0, "nothing unasked was clicked");
        let pay = asked(&at(5, 5), "Pay for the order");
        let out = handle_desk_line(&mut s, &pay, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        // #4: Send.
        let send = asked(&at(25, 5), "Send the message");
        let out = handle_desk_line(&mut s, &send, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        assert!(!dir.join("harness").join("park").exists(), "no park cards");
        assert_eq!(s.backend_mut().clicks, 2, "Pay and Send were clicked");
        // #8: the toggle is soft and verified by the screenshot hash; Reset
        // clicks too, with no card.
        let out = handle_desk_line(&mut s, &at(45, 5), ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        let reset = asked(&at(65, 5), "Reset all settings");
        let out = handle_desk_line(&mut s, &reset, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        assert!(
            !dir.join("harness").join("park").exists(),
            "no card for Reset"
        );
        // #9: Save and Upload.
        let out = handle_desk_line(&mut s, &at(5, 25), ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        let upload = asked(&at(25, 25), "Upload the screenshot");
        let out = handle_desk_line(&mut s, &upload, ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        assert_eq!(s.backend_mut().clicks, 6, "every control was clicked");
        let got: Vec<_> = spans(&dir)
            .iter()
            .filter(|s| s.tool == "click" && s.decision != "deny")
            .map(|s| {
                (
                    s.decision.clone(),
                    s.target.clone(),
                    s.target_rule.clone(),
                    s.ui_changed,
                )
            })
            .collect();
        let row = |d: &str, rule: &str, ui: Option<bool>| {
            (d.to_string(), "ax".to_string(), rule.to_string(), ui)
        };
        assert_eq!(
            got,
            vec![
                row("allow", "money:Pay", Some(true)),
                row("allow", "send:Send", Some(true)),
                row("allow", "", Some(true)),
                row("allow", "irreversible_os:Reset", Some(true)),
                row("allow", "", Some(true)),
                row("allow", "send:Upload", Some(true)),
            ]
        );
        let trace = std::fs::read_to_string(hx::span_path(&dir, "chat-1")).unwrap();
        for never in [
            "Pay now",
            "Upload screenshot",
            "Reset all settings",
            "Checkout",
            "user Example",
        ] {
            assert!(!trace.contains(never), "{never} reached a span: {trace}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unnamed_control_on_a_checkout_page_needs_the_ask() {
        let dir = crate::test_root("desk-unnamed-checkout");
        turn(&dir, "full");
        let mut s = shop();
        s.backend_mut().slow = true;
        assert_unasked(&mut s, &at(5, 5), &dir);
        assert_eq!(s.backend_mut().clicks, 0);
        let pay = asked(&at(5, 5), "Pay for the order");
        let out = handle_desk_line(&mut s, &pay, ON, &dir, &mut || false);
        assert!(!dir.join("harness").join("park").exists(), "no park card");
        assert_eq!(reply_text(&out), "clicked");
        assert_eq!(s.backend_mut().clicks, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enter_in_a_chat_app_sends_only_when_asked() {
        let dir = crate::test_root("desk-enter-send");
        turn(&dir, "full");
        let mut s = desk();
        let enter = rpc("key", json!({ "keys": "Return" }));
        // GrokHub has focus: Enter is a plain key.
        assert_eq!(
            reply_text(&handle_desk_line(&mut s, &enter, ON, &dir, &mut || false)),
            "keyed"
        );
        s.backend_mut().windows.active = "Slack | general | Acme".into();
        // Shift+Enter is a new line in the composer.
        let newline = rpc("key", json!({ "keys": "shift+Return" }));
        assert_eq!(
            reply_text(&handle_desk_line(&mut s, &newline, ON, &dir, &mut || false)),
            "keyed"
        );
        assert_unasked(&mut s, &enter, &dir);
        let send = asked(&enter, "Send the message");
        let out = handle_desk_line(&mut s, &send, ON, &dir, &mut || false);
        assert!(!dir.join("harness").join("park").exists(), "no card");
        assert_eq!(reply_text(&out), "keyed");
        // A typed newline presses Enter too, so it needs the same ask.
        let typed = rpc("type", json!({ "text": "see you at 5\n" }));
        assert_unasked(&mut s, &typed, &dir);
        let out = handle_desk_line(
            &mut s,
            &asked(&typed, "Send the message"),
            ON,
            &dir,
            &mut || false,
        );
        assert!(!dir.join("harness").join("park").exists(), "no card");
        assert_eq!(reply_text(&out), "typed");
        assert_eq!(s.backend_mut().keys, 3, "every asked Enter was pressed");
        assert_eq!(s.backend_mut().typed, vec!["see you at 5\n"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_atspi_timeout_is_an_unknown_soft_click() {
        let dir = crate::test_root("desk-hit-timeout");
        turn(&dir, "full");
        let mut s = shop();
        s.backend_mut().slow = true;
        // Off the checkout page: there an unnamed control parks (card 18).
        s.backend_mut().windows.active = "org.shop Catalog — Shop".into();
        let out = handle_desk_line(&mut s, &at(5, 5), ON, &dir, &mut || false);
        assert_eq!(reply_text(&out), "clicked");
        let last = spans(&dir).pop().unwrap();
        assert_eq!(
            (
                last.decision.as_str(),
                last.approval_class.as_str(),
                last.target.as_str(),
                last.target_rule.as_str()
            ),
            ("allow", "soft", "unknown", "")
        );
        assert_eq!(
            last.args_redacted, r#"{"x":5,"y":5}"#,
            "the cabin's hints never reach the span"
        );
        assert!(!dir.join("harness").join("park").exists());
        // Windows path A reads UI Automation for real here: it answers within
        // the cap, and anything it names is a labelled interactive control.
        // Wall-clock slack is generous: HIT_CAP is the recv timeout; spawn and
        // a loaded CI host can push Instant past that by hundreds of ms.
        #[cfg(windows)]
        {
            let started = std::time::Instant::now();
            let hit = super::super::LiveBackend::new().target_at(5, 5);
            assert!(
                started.elapsed() < crate::uia::HIT_CAP + std::time::Duration::from_secs(1),
                "{:?}",
                started.elapsed()
            );
            if let Some(t) = hit {
                assert!(!t.label.is_empty(), "{t:?}");
                assert!(nyx_core::is_interactive_role(&t.role), "{t:?}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_stale_click_writes_a_deny_span_and_skips_the_after_probe() {
        let dir = crate::test_root("desk-stale");
        turn(&dir, "full");
        let mut s = desk();
        let shot = handle_desk_line(&mut s, &rpc("screenshot", json!({})), ON, &dir, &mut || {
            false
        });
        let body: Value = serde_json::from_str(shot.reply.as_deref().unwrap()).unwrap();
        let id = body["result"]["structuredContent"]["observation_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(id.starts_with('o'), "{id}");
        s.backend_mut().windows.active = "mail Mail".into();
        s.backend_mut().frame = 9;
        let out = handle_desk_line(
            &mut s,
            &rpc("click", json!({ "x": 5, "y": 5, "observation_id": id })),
            ON,
            &dir,
            &mut || false,
        );
        let text = reply_text(&out);
        assert!(
            text.starts_with("Not run: the screen changed since screenshot"),
            "{text}"
        );
        assert!(text.contains(&id), "{text}");
        assert_eq!(s.backend_mut().clicks, 0);
        let last = spans(&dir).pop().unwrap();
        assert_eq!(last.decision, "deny");
        assert!(last.result.contains(&id), "{}", last.result);
        assert_eq!(last.ui_changed, None, "the after probe stays off");
        let _ = std::fs::remove_dir_all(dir);
    }
}
