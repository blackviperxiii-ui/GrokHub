# Compass: nyx-core (shared brain)

## Owns
- The pure logic every surface shares, so Linux and Windows do not grow a second protocol: chat routing and models, slash parsing, chips, history, projects, automations, Pulse and the update feed, pairing and hub state, desktop MCP protocol, channels, AMR memory, motion constants.
- No UI. HTTP goes through one client facade, `crates/nyx-core/src/http.rs` (ureq 3). The other network exits (loopback sockets in `game_watch_rl.rs` and `game_watch_gsi.rs`) and every HTTP caller are listed in `crates/nyx-core/tests/offline_guard.rs`. Serde stack plus minisign/toml/quick-xml/rusqlite; Windows adds `win_acl` (`crates/nyx-core/Cargo.toml`).
## Quick commands
- `cargo test -p nyx-core --locked -- --test-threads=1`
- `cargo test -p nyx-core --test compass_paths` (these compass files)
## Key files
- `crates/nyx-core/src/lib.rs`: the `pub mod` list and the flat `pub use` re-exports that other crates import. `crates/nyx-core/src/defect_ledger.rs`: shared failure signatures and a per-run ledger (fixed vs still-failing delta; same signature + unchanged diff stalls early), plus the files a failed browser check kept (`artifacts`). Used by `nyx-agent` `edit_verify` and `workflow` gate retries; a one-line `Checkpoint.defects` summary rides the resume block.
- `crates/nyx-core/src/state.rs` (`HubState`, `state_for_disk`) and `crates/nyx-core/src/pair.rs`. Messaging channels' trust rules (`DmTrust` pairing codes, `verify_webhook` HMAC over `"{timestamp}.{body}"`, webhook `Filter`s) are in `crates/nyx-core/src/msg_channels.rs`; outbound signed lifecycle posts use `crates/nyx-core/src/outbound_webhooks.rs` (`sign_webhook` mirrors verify). `crates/nyx-core/src/msg_telegram.rs` turns a Telegram `getUpdates` reply into direct messages and decides each through `DmTrust`, and `msg_discord.rs` does the same for Gateway `MESSAGE_CREATE` DMs (no network yet).
- `crates/nyx-core/src/host_safety.rs`: `forbidden_reason` (leaf match plus assignment/`+`/`$(echo)`/`chr()` deobfuscation and `base64|sh` rebuild refuse) and `recall_hits`. `crates/nyx-core/src/ssrf.rs`: `ip_blocked` / `host_name_blocked`; `public_http_url` uses them (dialers add `public_only_resolve`, never env proxy).
- Also: `panel_spec.rs` (generative UI validate-only), `watch_learn.rs` (pure SD1 step extract), `connectivity.rs`, `fix_plan.rs` (SC2). `crates/nyx-core/src/offline.rs`: Offline only switch (`{config}/offline.toml`, `GROKHUB_OFFLINE_ONLY=1`). `enabled`, `set`, `check_url` / `check_host` (loopback and LAN pass), `refuse`, `OFFLINE_MSG`. `connectivity::state` reads Offline while on. Every network exit is listed in `crates/nyx-core/tests/offline_guard.rs` (`GUARDED`); a new one fails until it is listed with its check.
- Motion timings and Settings theme ids (`ops-dark`, `oled-black`, `soft-charcoal`, classic `dark` / `light` / `system`) are shared across surfaces.
- `crates/nyx-core/src/paths.rs`: `user_home`, `config_dir`. In a test build `config_dir` is a temp folder (`crates/nyx-core/src/test_support/data_dir.rs`): a crate that depends on nyx-core turns on its `test-support` feature in `[dev-dependencies]`, never in `[dependencies]`. `diagnostics.rs`: About clipboard + Labs Desktop zip (`DiagnosticsExport`, `write_diagnostics_zip`). `self_heal.rs`: error category + fingerprint, bounded heal playbooks, redacted local `ErrorReport` store (no chat/prompts/file contents; never off-device).
- `crates/nyx-core/src/wire.rs`: chat wire types (`AcpEvent`, `ToolCard`, `PermissionAsk`, `ElicitAsk`, `SessionMode`, `PermissionMode`, `GrokUsage`). `crates/nyx-core/src/proc_util.rs`: `hide_windows_console`, `output_within`, `capture_within`, `is_sigterm_status`, `run_night_check_command`. `automation_preflight.rs` / `blueprint_catalog.rs`: pre-run checks and slot-filled Automations starters. `automation_wait.rs`: condition / event-stream waits and delivery·run·completion lifecycle.
- `crates/nyx-core/src/model_lifecycle.rs`: what happens to installed local models when the signed catalog changes. `catalog_update.rs` `adopt`, and `tidy` at startup (`note_catalog` against `local/seen_catalog.json`), only write a ledger (`retire` then `record`, `local/retired_models.json`); the shell's hourly pass (`src-tauri/src/model_lifecycle/mod.rs`, called from `src-tauri/src/catalog_refresh.rs`) runs `run`. A changed row that is installed is downloaded into `.replacing/<id>`, verified (size and pinned SHA-256), swapped in and only then is the old file deleted; a failed download keeps the old model, tells once and retries. A dropped row that nothing uses is removed with its files, parts, staging and references (`Env::in_use`, `ownFiles` and files a live row still uses are never touched). Listed files stay loadable meanwhile (`stand_ins`), a pin moves to the successor, and a pinned dropped model stays. Notices go to `local/model_notices.json` and the Models page. Tests: `model_lifecycle_tests.rs`.
## Change recipe
- New helper: write it in its module with a literal-value test, then add it to that module's `pub use` block in `lib.rs`; nyx-shell and the other crates import flat names (`use nyx_core::{...}`).
- New module: `pub mod x;` in `lib.rs` plus its re-exports. An HTTP call goes through `http.rs`, and any network exit is listed in `offline_guard.rs`.
## What breaks it
- Renaming a re-exported item: it breaks nyx-shell, nyx-hub, and nyx-agent in one go. Grep the workspace first.
- Editing scripts or packaging: `hands.rs`, `desktop_entry.rs`, and `channel.rs` tests read `scripts/` and `packaging/` and assert on their text.
## What depends on it
- Every other crate in the workspace `Cargo.toml`. The hub serves `HubState`.
## Non-obvious
- `cabin_static_rules` / `cabin_learned_tail` (`cabin_rules.rs`) split the prompt-cache prefix from the volatile brief; the app joins them via `system_prompt_parts`.
- `now_ms`, `user_home`, `redact_secrets`, and `redact_recall` (secrets + PII, `crates/nyx-core/src/pii.rs`) live here; reuse them instead of re-deriving HOME, time, or redaction.
- `crates/nyx-core/src/goal.rs` stores per-chat intentions next to `ThreadGoal`. `set_intention_status` changes status only.
- `state_for_disk` strips the live frame before `hub-state.json` is written (`disk_omits_frame`); writes are 0600 / user-only DACL (`win_acl` on Windows).
- Some modules assert on their own source with `include_str!` (`chips.rs`, `state.rs`); a reworded string or moved fn can fail a test.
- Sign-in keychain helpers live in `crates/nyx-core/src/xai_signin.rs` alongside `xai_keychain.rs`.
- The harness is not here: it lives in `crates/nyx-agent/src/harness/mod.rs`.
## See also
- [amr](amr.md), [slash](slash.md), [desktop-mcp](desktop-mcp.md), [nyx-hub](nyx-hub.md), [install-scripts](install-scripts.md)
