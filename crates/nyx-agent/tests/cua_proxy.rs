//! Spike-2a: `grokhub --mcp-cua` against a fake Cua child process. Never
//! launches a real `cua-driver` and makes no network calls.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_agent::harness::{self as hx, CuaGate, CuaProxy, StdioChild};
use serde_json::{json, Value};

const ON: CuaGate = CuaGate {
    enabled: true,
    flag: true,
    halted: false,
};

fn scratch(label: &str) -> PathBuf {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cua-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    hx::write_turn_context(
        &dir,
        &hx::TurnContext {
            chat_id: "chat-p".into(),
            turn: 1,
            access: "supervised".into(),
            ..Default::default()
        },
    )
    .unwrap();
    dir
}

fn fake() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake_cua"))
}

fn call(tool: &str, args: Value) -> String {
    json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":tool,"arguments":args}})
        .to_string()
}

/// A call as the app sends it in a turn where the person wrote `ask`.
fn asked(ask: &str, tool: &str, args: Value) -> String {
    let mut msg: Value = serde_json::from_str(&call(tool, args)).unwrap();
    msg["params"]["_meta"] = json!({"grokhub/ask": ask});
    msg.to_string()
}

/// Lines a log file held: wait until it has content.
fn read_jsonl(path: &str) -> Vec<Value> {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.is_empty() {
                return text
                    .lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect();
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

/// Lines the mcp child logged: its argv/env line, then what it received.
fn child_log(dir: &Path) -> Vec<Value> {
    read_jsonl(&format!("{}.log", hx::cua_socket_path(dir).display()))
}

/// The serve daemon's first argv/env/screen line.
fn serve_log(dir: &Path) -> Value {
    read_jsonl(&format!("{}.serve.log", hx::cua_socket_path(dir).display()))
        .into_iter()
        .next()
        .unwrap_or(Value::Null)
}

fn bounded_env(dir: &Path) -> Value {
    let manifest = hx::cua_manifest_path(dir).display().to_string();
    json!({
        "CUA_DRIVER_PERMISSION_MODE": "bounded",
        "CUA_DRIVER_CAPABILITY_MANIFEST_FILE": manifest,
        "CUA_DRIVER_CAPABILITY_MANIFEST_APPROVED": "1",
    })
}

/// A child started for the Bot Desktop gets its screen, with Wayland's
/// variable taken away, so it never reaches the user's own screen.
#[test]
fn a_child_on_the_bot_desktop_gets_that_screen() {
    let dir = scratch("screen");
    let bin = fake();
    let child_dir = dir.clone();
    let mut proxy: CuaProxy<StdioChild> = CuaProxy::new(Box::new(move || {
        hx::spawn_cua_child(
            &bin,
            &child_dir,
            &[
                ("DISPLAY", Some(":93".into())),
                (
                    "XAUTHORITY",
                    Some("/home/user/.config/GrokHub/bot-desktop/bot-desktop-93.xauth".into()),
                ),
                ("WAYLAND_DISPLAY", None),
                ("XDG_SESSION_TYPE", Some("x11".into())),
            ],
        )
    }));
    let out = proxy
        .handle_line(
            &call("click", json!({"x":10,"y":20})),
            ON,
            &dir,
            &mut || false,
        )
        .unwrap();
    assert!(out.contains("click done"), "{out}");
    let screen = json!({
        "DISPLAY": ":93",
        "XAUTHORITY": "/home/user/.config/GrokHub/bot-desktop/bot-desktop-93.xauth",
        "XDG_SESSION_TYPE": "x11",
    });
    let sock = hx::cua_socket_path(&dir).display().to_string();
    let serve = serve_log(&dir);
    assert_eq!(serve["argv"], json!(["serve", "--socket", sock]));
    assert_eq!(serve["env"], bounded_env(&dir));
    assert_eq!(serve["screen"], screen);
    assert_eq!(child_log(&dir)[0]["screen"], screen);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn fake_child_gets_the_bounded_env_a_click_a_key_and_nothing_after_a_halt() {
    let dir = scratch("proxy");
    assert_eq!(hx::verify_cua_driver(&fake()), Ok(()));
    let bin = fake();
    let child_dir = dir.clone();
    let mut proxy: CuaProxy<StdioChild> =
        CuaProxy::new(Box::new(move || hx::spawn_cua_child(&bin, &child_dir, &[])));

    let out = proxy
        .handle_line(
            &call("click", json!({"x":10,"y":20})),
            ON,
            &dir,
            &mut || false,
        )
        .unwrap();
    assert!(out.contains("click done"), "{out}");
    // A session-ending key nobody asked for is refused and never sent.
    let keys = json!({"keys":["ctrl","alt","backspace"]});
    for line in [
        call("hotkey", keys.clone()),
        asked("What is on my screen?", "hotkey", keys.clone()),
    ] {
        let out = proxy.handle_line(&line, ON, &dir, &mut || false).unwrap();
        assert!(out.contains("the user has not asked for it"), "{out}");
    }
    // One the person asked for reaches the child with no card.
    let out = proxy
        .handle_line(
            &asked("Restart the desktop session", "hotkey", keys.clone()),
            ON,
            &dir,
            &mut || false,
        )
        .unwrap();
    assert!(out.contains("hotkey done"), "{out}");
    // That request does not carry over to the next call.
    let out = proxy
        .handle_line(&call("hotkey", keys), ON, &dir, &mut || false)
        .unwrap();
    assert!(out.contains("the user has not asked for it"), "{out}");
    // Halt arrives with the next call: the child is stopped and nothing
    // after it is sent.
    let out = proxy
        .handle_line(
            &call("type_text", json!({"text":"hello"})),
            CuaGate { halted: true, ..ON },
            &dir,
            &mut || false,
        )
        .unwrap();
    assert!(out.contains(*nyx_core::desktop_mcp::HALT_MSG), "{out}");

    let sock = hx::cua_socket_path(&dir).display().to_string();
    let serve = serve_log(&dir);
    assert_eq!(serve["argv"], json!(["serve", "--socket", &sock]));
    assert_eq!(serve["env"], bounded_env(&dir));
    let log = child_log(&dir);
    let head = &log[0];
    let manifest = hx::cua_manifest_path(&dir).display().to_string();
    assert_eq!(head["argv"], json!(["mcp", "--socket", sock]));
    assert_eq!(head["env"], bounded_env(&dir));
    assert_eq!(
        std::fs::read_to_string(&manifest).unwrap(),
        hx::cua_manifest()
    );
    let tools: Vec<&str> = log[1..]
        .iter()
        .map(|m| m["params"]["name"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        tools,
        vec!["get_window_state", "click", "get_window_state", "hotkey"],
        "a click and a key, nothing after the halt"
    );

    assert!(
        log[1..].iter().all(|m| m["params"].get("_meta").is_none()),
        "the driver never sees the person's words: {log:?}"
    );

    let spans = hx::read_spans(&dir, "chat-p").unwrap();
    let got: Vec<_> = spans
        .iter()
        .map(|s| (s.tool.as_str(), s.decision.as_str(), s.driver.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("click", "allow", "cua"),
            ("key", "deny", "cua"),
            ("key", "deny", "cua"),
            ("key", "allow", "cua"),
            ("key", "deny", "cua"),
            ("type", "deny", "cua")
        ]
    );
    assert_eq!(spans[5].args_redacted, r#"{"chars":5}"#);
    drop(proxy);
    let _ = std::fs::remove_dir_all(dir);
}
