# Compass: desktop MCP (`nyx-desktop` server)

## Owns
- `grokhub --mcp-desktop`: a stdio JSON-RPC MCP server the native engine reaches as `nyx-desktop` (tools appear as `nyx-desktop__<tool>`): `list_monitors`, `screenshot`, `screen_controls`, `click`, `set_control_text`, `move`, `drag`, `scroll`, `type`, `key`, `open_app`, `focus_window`, `delete_files`.
- Pure protocol, geometry, and key parsing in nyx-core; the OS backends (X11, Wayland/KDE portal + libei, uinput, ydotool fallback, Windows SendInput + xcap) in nyx-desktop. The app that hosts them installs a `host::Host` (config folder, switches, lock titles, click target): the cabin in the retired cabin's desktop_mcp.rs, the Tauri shell in `src-tauri/src/lib.rs` with the readers in `crates/nyx-desktop/src/screen.rs`.
- Spike-2a: `grokhub --mcp-cua` (`run_cua_stdio`), registered as `grokhub-cua` only while desktop control and the `cuaDriver` flag in `app.json` are both on (Linux and macOS; `cua_wanted`, `cua_platform`). It starts `cua-driver serve --socket <config>/cua/driver.sock` (runtime daemon) then `cua-driver mcp --socket` on the same path in `bounded` mode with the cabin manifest (both inherit Bot Desktop `DISPLAY` when that screen runs, and neither starts while its switch is on and the screen is down), and gates every call in `crates/nyx-agent/src/harness/cua.rs` before forwarding.
## Quick commands
- `cargo test -p nyx-core desktop_mcp` (pure JSON-RPC, geometry, key combos)
- `cargo test -p nyx-desktop` (backend routes with fakes; never opens a portal or `/dev/uinput`)
- `cargo test -p nyx-agent cua` and `cargo test -p nyx-agent --test cua_proxy` (fake Cua child `crates/nyx-agent/src/bin/fake_cua.rs`; never a real `cua-driver`)
## Key files
- `crates/nyx-core/src/desktop_mcp.rs`: `DesktopServer`, `DesktopBackend`, `CallGate`, `DESKTOP_MCP_SERVER`, `DESKTOP_MCP_RULE`, `OFF_MSG` / `HALT_MSG` / `LOCK_MSG`.
- `crates/nyx-desktop/src/lib.rs`: `run_stdio`, `LiveBackend`, halt stamp, registration.
- `crates/nyx-desktop/src/harness_gate.rs`: path A pre-check, park, spans, and the `ui_changed` probe (`handle_desk_line`).
- `crates/nyx-desktop/src/apps.rs`: open an app, list and focus windows, and move files to the trash (Linux: gtk-launch / gio launch, X11 EWMH, a KWin script on KDE Wayland, gio trash / trash-put; Windows: ShellExecuteW, EnumWindows, SetForegroundWindow, SHFileOperationW with undo).
- `crates/nyx-desktop/src/wayland.rs`, `crates/nyx-desktop/src/x11.rs`, `crates/nyx-desktop/src/windows.rs`; Linux broker in `crates/nyx-desktop/src/broker.rs`.
## Change recipe
- New tool: add its schema in `tool_schemas` and its arm in `DesktopServer` dispatch (core), add it to `is_input_tool` if it moves input, extend `DesktopBackend` if the OS must act, implement it in each backend, then classify it in `desk_classify` (harness).
- New Wayland route: add it to the chain in `crates/nyx-desktop/src/fallback.rs` and drive it with the existing fakes.
## What breaks it
- Any `println!` on the server path: stdout is JSON-RPC only; logs go to stderr.
- Skipping the pre-check: `run_stdio` calls `harness_gate::handle_desk_line` (pre-check, park, then `handle_line`) on every OS, even under Always.
- Deleting before the park: `delete_files` is hard class Delete and only runs after user's click; it checks every path first and deletes none if one is bad.
- Writing the Cua gate into user config: `set_cabin_cua` holds it as a native MCP slot that never lands in `mcp.json`. Handing the model the Cua socket, or running Cua in `standard` / `unrestricted` mode (`cua_spawn_env` sets `bounded` and strips `CUA_ENV_REMOVE`).
## What depends on it
- Native engine computer use (`gate::is_desktop` names the `nyx-desktop__*` tools), Settings → Let Grok control the desktop, and the harness spans and parked cards in the cabin.
## Non-obvious
- `desktop_control` is re-read from `app.json` for every call, so the Settings switch takes effect without restarting the server. Halt is a stamp file compared with the process start time (`stamp_halts`).
- Coordinates are pixels in the last screenshot of that monitor (or `all`), not physical pixels; before any screenshot they are the monitor's native pixels (`COORD_NOTE`). Each screenshot mints an `observation_id`; click/move/drag/scroll/type/key refuse when the live screen no longer matches that observation. `screen_controls` stores refs against that observation for 30 seconds; a click or `set_control_text` with a stale or unknown ref says to read the controls again.
- On Linux the cabin holds the portal session and lock; the MCP process talks to it over `desk.sock` (broker), and a second process cannot open another session.
- An update can move the exe, so sync_native_cua re-reads the current exe path whenever the desktop switch or the engine starts.
- Unattended Ask denies desktop tools (`Gate` `attended: false`); Plan and btw deny them even on Auto or Always.
## See also
- [harness](harness.md), [nyx-agent](nyx-agent.md), nyx-shell
