# Compass: nyx-hub (LAN `/v1` hub)

## Owns
- The tiny_http server for paired computers: `/v1/health` and `/health` (no auth), `/v1/pair`, then bearer-token routes `/v1/status`, `/v1/snapshot` (retired, returns `410 Gone`), `/v1/inhabit`, `/v1/frame`, `/v1/sync/delta`, `/v1/sync/blob`, `/v1/fleet` (machine cards, `nyx-core` `fleet`). `POST /v1/hook/<name>` takes no token: an inbound webhook proves itself with `X-Webhook-Signature` / `X-Webhook-Timestamp` and is queued by `nyx-core` `msg_channels::receive`. The phone routes (task, inbox, results, frame.jpg, voice client-secret) were removed 2026-10-07.
- Two entry points with one bootstrap (`run`): the standalone `nyx-hub` binary and `grokhub --hub`; the shell embeds it with `serve_lan`. `nyx-hub sync` triggers manual E2EE mesh sync.
- Opt-in `--mcp-bridge` stdio MCP (`grokhub-bridge`): read-only unsealed AMR `memory_search` and `automation_status` for local IDE clients. Never opens `.sealed` nodes; never listens on a port.
## Quick commands
- `GROKHUB_HUB_PORT=18766 cargo run -p nyx-hub` (the `.cursor/environment.json` terminal)
- `cargo test -p nyx-hub -- --test-threads=1` (loopback binds via `serve_background`)
- `cargo test -p nyx-hub mcp_bridge` (sealed denial + bridge tools)
## Key files
- `crates/nyx-hub/src/server.rs`: routing, `bearer`, `MAX_BODY` (8 MiB), `MAX_IN_FLIGHT` (64), `serve` / `serve_background` / `serve_lan`.
- `crates/nyx-hub/src/lib.rs`: `parse_args`, `run` (`purge_legacy_hub_snapshots`, load state, rotate pair code, persist every 2 s).
- `crates/nyx-hub/src/sync_cli.rs`: `nyx-hub sync` manual E2EE sync across paired peers.
- `crates/nyx-hub/src/mcp_bridge.rs`: `--mcp-bridge` stdio server (`search_unsealed`, `automation_status`).
- `crates/nyx-hub/src/main.rs`: port from `GROKHUB_HUB_PORT`, state path.
- `crates/nyx-hub/src/bin/grokhub.rs`: shim forwards `--mcp-bridge` to `nyx-hub`.
- `crates/nyx-core/src/state.rs` (`HubState`, `DEFAULT_PORT`, `state_for_disk`, `purge_legacy_hub_snapshots`; `HUB_KIND` lives in `crates/nyx-proto/src/lib.rs`) and `crates/nyx-core/src/pair.rs` (`PAIR_TTL_MS`, `PAIR_MAX_TRIES`).
## Change recipe
- New route: add the `method` + `path` arm in `server.rs` after the token check (unless it must be public), keep hub-lock time short, and add a loopback test like `pair_frame_contract`.
- New persisted field: add it to `HubState` and decide in `state_for_disk` whether it may reach `hub-state.json`.
## What breaks it
- Holding `hub.lock()` across JSON parse or socket I/O.
- Persisting the live frame (`disk_omits_frame`), or an old `hub-state.json` failing to load and getting quarantined (`old_hub_state_with_phone_rows_still_loads`).
- Binding before `--version` / `--help` return (`standalone_hub_version_and_help_must_not_bind` slices `crates/nyx-hub/src/main.rs` at `nyx_hub::run(`) or printing the pair code (`standalone_hub_rotates_expired_and_does_not_print_the_code` slices `lib.rs` at `pub fn run(`).
## What depends on it
- Computer-to-computer pairing, E2EE `/sync`, the Devices page, `packaging/systemd/nyx-hub.service`, and `scripts/install.sh` (disables that unit, because it blocks the app's own hub).
## Non-obvious
- `serve` defaults to `127.0.0.1` so a fresh install never triggers a Windows Firewall prompt; opt-in LAN mode (`allowLanListeners` in Settings) allows `0.0.0.0`, with pairing (15 min codes, burned after 10 wrong guesses) as the gate. Turning that on moves running share and companion listeners to the network on the same port and keeps their codes.
- Standalone `main.rs` finds state via `GROKHUB_CONFIG`, then `HOME/.config/GrokHub`, then the cwd; it does not use `%APPDATA%` like `config_dir()` in `crates/nyx-core/src/paths.rs`.
- `HUB_KIND` (`grokhub-hub-v1`) is what `--doctor` and paired computers probe; changing it is a protocol break.
- Plaintext `/v1/snapshot` is retired (`410 Gone` for authenticated callers; `401`/`403` preserved). Startup migration strips any legacy `snapshot` field from `hub-state.json` and app-managed backup/temp copies without importing it.
- Local inbox helpers (`enqueue_local`) queue on this computer only; no route lets a peer add or read tasks (`phone_routes_are_gone`). Desktop `/send` starts a read-only background run, not a queued task; `enqueue_local` stays for tests.
## See also
- [nyx-core](nyx-core.md), [mesh-sync](mesh-sync.md), [install-scripts](install-scripts.md)
