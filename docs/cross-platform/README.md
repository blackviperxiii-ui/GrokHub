# Cross-platform recode (Tauri 2 + React + TS)

Goal: GrokHub on Windows, macOS, Linux, iOS, Android and the web. The Rust
crates (`nyx-core`, `nyx-agent`, `grokhub-hub`) stay and sit behind
Tauri commands. Nyx Agent is built with Tauri; the egui cabin is retired.

Phase 0 started from `beta` @ `f0a5c7a` (2026-10-23).

## Decisions

- **Tauri is the shipping shell.** Nyx Agent is built with Tauri. Electron stays
  out. Older "No Electron. No Tauri." notes applied only to the retired egui
  cabin.
- **Repo rules win** over any planning notes where they differ. Since #832
  (2026-10-24; confirmed 2026-10-25) those rules are:
  - Every PR targets beta. Never add a hold label. Open the PR without a
    hold label, put the local proof in the PR body, and stop; the
    maintainer's integrator verifies and squash-merges it after an
    independent review. Only promoting `beta` → `main` (and tags/releases)
    needs the maintainer's approval.
  - `.github/`, `clippy.toml` and release-script changes ship in the PR like
    any other change.
- **Web backend (2026-10-25):** the web app is a remote for GrokHub
  running on your own computer, not `grokhub-hub` as a hosted service. The
  desktop runs the chats and keeps the key.
- **Packaging (2026-10-25):** the shell ships as Tauri's own bundles
  (.deb, .AppImage, NSIS setup .exe, .dmg). AUR, Inno and the cabin tarball
  stayed for the cabin only until the shell reached parity. With the cabin
  retired, the Inno Setup and the tarball scripts are gone and both
  PKGBUILDs build the shell and the hub.

## Phases

Each phase is one PR into `beta`, or smaller.

| Phase | Scope | Accept |
|-------|-------|--------|
| 0 | Decisions and baseline (this doc) | Docs-only PR, local docs checks pass (AGENTS.md Local build and proof) |
| 1 | Portable core: feature-gate platform code and deps | `cargo check` green for x86_64/aarch64 apple-darwin, aarch64-apple-ios, aarch64-linux-android, and wasm32-unknown-unknown (core and hub-client parts). Existing Linux and Windows tests unchanged and green |
| 2 | Tauri desktop shell (`src-tauri/`, `ui/`) next to egui: chat, settings, tray | Linux, Windows and macOS bundles build. A tauri-driver smoke test sends a chat to a mocked model server and renders the reply |
| 3 | Desktop parity: Pulse, Automations, approvals and consent, memory, MCP, computer-use | Approval-gate tests show that risky actions block without an OK on all three desktop OSes |
| 4 | Android and iOS | Emulator and simulator smoke tests (sign-in mocked, chat round-trip) pass. Capability flags hide desktop-only features |
| 5 | Web, using the chosen backend | `vite build` passes, a Playwright chat round-trip against the mocked backend passes, and the pairing code is never kept in browser storage |
| 6 | Release: `cargo xtask bump` and CHANGELOG artifact lines for the new platforms | A tag dry-run produces every artifact, signed where secrets exist |
| 7 | Rework the open backlog items for the new app | Each open item has a decision (rewrite, merge or close) recorded. The egui QA items were triaged on 2026-10-24 and folded into the recode item |

Desktop-only features (computer-use, screen capture, the indexers, local MCP
stdio servers, D-Bus and systemd) sit behind a per-platform `Capabilities`
report, and the UI hides what a platform lacks. Mobile and web get chat,
memory, automations and HTTP MCP only. Every platform has its own sign-in and
secure storage, and never reads the Grok CLI credentials.

## Phase 1 baseline survey

`cargo check --locked -p <crate> --target <t>` on `f0a5c7a` (Linux host, no
cross C toolchains):

| Target | core / hub / agent | First blocker |
|--------|--------------------|---------------|
| aarch64-apple-darwin | fail | `ring` (via `reqwest` → `rustls`) needs Apple `cc`. This is a host toolchain gap: run it on a macOS runner |
| aarch64-apple-ios | fail | `ring` needs `xcrun`. Needs a macOS runner |
| aarch64-linux-android | fail | `ring` needs `aarch64-linux-android-clang`. Needs the NDK on the runner |
| wasm32-unknown-unknown | fail | `getrandom` 0.2 without the `js` feature. This is a real code gap |

Native-target failures say nothing about the Rust code yet, so the next check
belongs on the right runners. Wasm needs a real split: `rusqlite` (bundled C),
`reqwest`/`ureq` blocking I/O, `tiny_http`, `keyring` and the filesystem cannot
run in `wasm32-unknown-unknown`. The web client probably needs a small
types-and-protocol crate with no I/O, which both `grokhub-hub` and the web build
use.

`target_os` cfgs: 113 across the workspace. Most are in
`nyx-desktop` (wayland, lib, apps) and stay desktop-only.
In `nyx-agent` they sit in `sudo_pass.rs`, `tools/shell.rs`,
`indexers/{power,paths}.rs`, `harness/{backend,at_rest}.rs`,
`route/local_perf.rs` and `brain/playbook.rs`.

## Phase 1 status

- `crates/nyx-proto` holds the hub wire types (`hub_sync`, `inhabit`,
  `HUB_KIND`) with no I/O and builds for `wasm32-unknown-unknown`.
  `nyx-core` re-exports them at their old paths.
- With the C toolchains in place, the Rust code in `nyx-core`,
  `grokhub-hub` and `nyx-agent` already passes clippy for both macOS
  targets, `aarch64-apple-ios` and `aarch64-linux-android`. The one fix was for
  iOS: `apple-native-keyring-store` needs its `protected` feature there.
- The disabled CI workflows define a `cross-check` job that runs that clippy
  matrix on macOS and Ubuntu (NDK) runners; agents should not expect it to run.
- Android keyring (Order 966): keyring's `v1` facade still has no Android
  store, so phone builds depend on `android-native-keyring-store` +
  `keyring-core` behind `cfg(target_os = "android")`. Startup calls
  `nyx_agent::keyring_blob::ensure_android_store()` (SharedPreferences
  sealed with the OS Keystore) before `use_os_keyring`, and `OsBackend`
  reads/writes through `keyring_core::Entry` on Android only.


## Phase 2 status

The shell lives in `src-tauri/` (Rust, package `grokhub-shell`) and `ui/`
(Vite + React + TS). It is its own Cargo workspace with its own
`src-tauri/Cargo.lock`, so the main workspace's jobs never need the webview
system libraries. `cargo xtask bump` keeps the grokhub-* versions in that
lockfile in step, and `bump --check` fails if they drift.

- Chat streams one reply per turn through `nyx_agent::XaiClient` and shows
  each text piece as it arrives. Stop keeps the partial reply. (Phase 3a
  replaced this with the agent loop, below.)
- Settings: model and close-to-tray in `shell.json` in the GrokHub config
  folder. The xAI API key lives in the OS keychain (service `GrokHub`, account
  `shell-console-key`). Sign in with Grok (device code) is in Settings →
  Account on desktop and iOS; its tokens live in the keychain under account
  `shell-xai-oauth`, and a live sign-in is used before the key. Android gets
  it once the keyring has an Android store. `GROKHUB_SHELL_OAUTH_URL` points
  sign-in at a loopback mock auth server for tests (plain-http loopback only).
- Tray: Show GrokHub and Quit. A left click shows the window.
- `GROKHUB_SHELL_RESPONSES_URL` points chat at a local mock model. Only
  plain-http loopback URLs are accepted, so it cannot move real traffic.
- Tests: `npm run lint` and `npm test` in `ui/` (ESLint and Vitest),
  `cargo test` and clippy in `src-tauri/`, and
  `node ui/e2e/smoke.mjs <binary>`. The smoke test drives the built shell
  through tauri-driver, sends a chat to a mock model and waits for the reply.
  `tauri-driver` has no macOS backend, so macOS only builds.

Build locally (Linux needs `libwebkit2gtk-4.1-dev`,
`libayatana-appindicator3-dev`, `librsvg2-dev` and `libasound2-dev`):

```sh
node scripts/stage-hub-sidecar.mjs          # Windows and macOS: builds grokhub-hub and stages it as the sidecar
npm ci --prefix ui
ui/node_modules/.bin/tauri build            # bundles in src-tauri/target/release/bundle
ui/node_modules/.bin/tauri build --debug --no-bundle
cargo install tauri-driver --locked
xvfb-run -a node ui/e2e/smoke.mjs src-tauri/target/debug/grokhub-shell
```

On Windows and macOS, run `node scripts/stage-hub-sidecar.mjs` before any
`cargo` or `tauri` command in `src-tauri/` (`tauri build`, `tauri dev`,
`cargo check`, clippy and `cargo test`), and again after a change under
`crates/`: nothing else rebuilds the staged hub. Without the staged file the
`src-tauri` build script stops with "resource path `grokhub-hub-<triple>`
doesn't exist" (`.exe` on Windows). On Linux the script does nothing.

## Phase 3 status

Phase 3 lands in slices, each its own PR into `beta`.

**3a, agent loop with approvals.** Chat runs `nyx_agent::NativeEngine`,
the loop the egui cabin uses, on one worker thread per conversation
(`src-tauri/src/agent.rs`).

- The gate is the cabin's attended Ask mode with computer-use off: reads run,
  while writes, commands and the other mutating tools emit a permission event and
  park until the UI answers. The answers are Allow once, Always allow (saved
  as a workspace rule, as in the cabin) or Deny. Stop cancels a parked tool
  without running it.
- Events reach the UI as `chat://event` (`text`, `tool`, `permission`,
  `error`, `done`). Tool calls show as cards.
- Settings has a work folder. When it is empty, the agent uses the cabin's
  default session folder.
- Gate tests in `src-tauri` run on Linux, Windows and macOS in the `shell` job.
  A write and a shell command each wait for an answer. Deny leaves no file.
  Allow writes it. Stop runs nothing. A read never asks. The tauri-driver smoke
  test does the same through the built app: nothing is written and the model
  is not called again until Allow once is clicked.

**3b, Automations.** An Automations page edits the cabin's own
`automations.json` (`src-tauri/src/automations.rs`), so a job made in either
app shows in both.

- Add takes plain text and uses the cabin's parser
  (`parse_nl_automation`): "every weekday at 9am …", "every day at 7am …" or
  "heartbeat every 30 min …". Pause, Resume and Remove work on one row and
  keep the rest. A file the shell cannot read is an error and is never
  overwritten.
- The UI sends its local weekday, hour and minute, so next-run times use the
  user's zone on every platform without a time-zone crate.
- Run now runs the job with `run_unattended` in Ask mode on a read-only
  session, as the cabin's scheduled Ask jobs do, so an allow rule cannot let a
  write through. It can read, every tool that needs an OK is refused, and the
  run is recorded on the row (run count, health). One job runs once at a time,
  and the page stays mounted so a run in flight is not lost on a tab change.
- Edits take a lock and reload the file first, and a cabin row with no id gets
  one written back, so Pause or Remove always finds the row it showed.
- Edit opens a box on the row with the job's words (`describe_automation`,
  the parser's inverse) and saves new words in place: the id, pause state,
  run count, health and any cabin check command stay. Words with no time are
  refused and nothing is written. Weekly, monthly, one-off and several-times
  jobs have no Edit, since the words cannot say their schedule.
- Scheduled jobs fire from the shell (`src-tauri/src/scheduler.rs`, desktop
  only) with the window open or in the tray, but only while the cabin is
  closed. The cabin writes a beat to `{config}/scheduler-lease.json`
  (`{owner, pid, beat_ms}`, `nyx_core::scheduler_lease`) every 30 s from
  its pulse. A beat under 90 s old keeps the shell from firing, so the cabin
  keeps priority while it is open. Otherwise the shell beats as `shell` (a
  second shell process defers to it) and checks for due jobs every 30 s.
- A due job is claimed before it runs: its last run, run count and next run
  are saved first, so a second tick, or a cabin that opens, finds it done.
  After a laptop sleep each job runs once, for its latest missed slot, and
  its next run is the next slot to come. The run is the same unattended,
  read-only Ask run as Run now, whatever the approvals setting, and its end
  goes to the window as `automations://ran` (the chat notice, the Activity
  Dock and the row's reply).
- A job with a check command runs that command first
  (`nyx_core::run_night_check_command`); the shell fires only when the
  receipt passes (`skip_night_check_receipt`), the same gate the cabin uses.
- The scheduler needs the local time. The window reports its clock at start
  and every 5 minutes (`set_scheduler_clock`); a paired browser does not,
  since it may be in another time zone. Until the window reports, nothing
  fires.
- Tests: Rust tests for add, edit, refusing text with no time, pause, resume,
  remove, a broken file, rows the cabin wrote, and a Run now whose write is
  refused; for the scheduler, a claim saved before the run, no second fire on
  the next tick, a fresh cabin lease holding every job, a stale one letting
  the shell fire, missed slots firing once, a failing check skipping without
  a fire, a passing check letting the shell fire, and a scheduled run whose
  write is refused. Core tests cover the lease, the check receipt, and the
  `describe_automation` round trip. vitest covers the page. The smoke test
  adds a job through the UI, checks `automations.json`, runs it and waits for
  the reply.

**3c, Memory.** A Memory page shows and edits the same `MEMORY.md` files the
cabin and the agent loop read (`src-tauri/src/memory.rs`): global notes in the
config folder's `memory/MEMORY.md`, project notes in the work folder's
`MEMORY.md`.

- Remember adds one line the way `/remember` does; Global files it in the
  global notes. Each file can also be edited and saved whole.
  A save sends the text the editor started from; if the file changed since
  (chat remembered something), nothing is written and the page reloads.
- Secrets are redacted before anything is written, and the page says when that
  happened. Files over 1 MB or not plain text are refused.
- Search runs `nyx_agent::search_memory`, the same index and scope recall
  uses: this work folder's notes and the global notes, never another folder's.
- When the cabin's AMR store is on, the page says recall does not read these
  files.
- Tests: Rust tests for add, edit with a redacted secret, a blank note, and a
  search that keeps other work folders out. vitest covers the page. The smoke
  test remembers a line through the UI, checks `MEMORY.md`, and finds it with
  search.

**3d, approval modes.** Settings has an Approvals choice, saved as
`approvals` in `shell.json`: Ask every time (the default), Auto, or Always
approve, the cabin's three permission modes.

- Chat builds its gate from it on every prompt (`shell_gate(mode)`), so a
  change applies to the next message in an open chat.
- Auto uses the cabin's judge (`auto_review`): routine steps run, the rest
  ask, and a judge failure asks.
- Always runs writes and commands without a card, but hard-class steps
  (delete, send, money, credentials, irreversible OS changes) still park for
  an OK in every mode. A test runs `rm notes.txt` under Always and checks it
  waits and the file survives a Deny.
- An unknown value in `shell.json` reads as Ask. Automations' Run now stays
  read-only whatever the mode.

**3e, Connectors.** A Connectors page lists the MCP servers in the same
`mcp.json` the cabin and chat use (`src-tauri/src/connectors.rs` over
`nyx_agent::mcp`).

- Opening the page reads the entries without starting any. Check all starts
  each enabled server and pings it, off the main thread, and shows connected
  with its tool count or the error.
- Reconnect restarts one server. Sign out forgets a server's sign-in.
- Disconnect asks "Disconnect {name}?" on the row first. Only a yes takes the
  entry out of `mcp.json`, through the same change ledger the cabin uses, and
  deletes its sign-in and saved token. Computer-use servers can't be
  disconnected here.
- Add… opens a sheet with the catalog the cabin ships (search, Add) and
  Paste config for an `mcpServers` block. Refresh reads newer names and
  descriptions from the official MCP registry, only when clicked. New entries
  are written enabled through the change ledger and start on Check or first
  use. Names already set up are kept as they are.
- A key connector shows a password field once added. Save key posts a
  credentials card through the harness park; only Save on that card seals the
  key and names it in `mcp.json`, and Deny or a timeout saves nothing.
- Sign in opens an HTTP server's https sign-in page in the browser and
  reconnects it with the new token. The switch on each row writes `enabled`
  through the change ledger; a server that is off is listed and never started.
- The web remote lists, checks, reconnects, signs out and disconnects. Adding,
  signing in, keys and the switch stay on the computer.
- Rust tests run a real stdio server (`ui/e2e/fake-mcp.mjs` under node) and a
  missing command. The smoke test writes an entry for that server, checks it
  connects with one tool, and checks the entry leaves `mcp.json` only after
  the question is answered.

**3f, Pulse.** A Pulse page shows the cabin's Feed and Ideas from the same
`updates.json`, ranked by the same rules (`nyx_core::pulse`), with the
Pulse ledger (`memory/pulse-ledger.md`) as input (`src-tauri/src/pulse.rs`).

- Feed opens first, one column of cards, newest first, ten at a time with
  more as you scroll (`ui/src/FeedCard.tsx`). A card shows the topic emoji
  (a bundled Fluent Emoji 3D picture when there is one, MIT, in
  `ui/public/emoji3d/`), the title, the snippet with its cites as links, and
  the cached images: one as a hero, two or three as a square gallery, each
  opening a lightbox with Download. Love and Discuss sit under it; the time
  and a menu (full date, Why I created this, Delete) sit top right.
- Edit feed instructions (the sliders button on the Feed tab) saves the
  writer's prompt. The writer posts at once, and the page checks for the new
  post every few seconds for half a minute.
- The shell writes its own posts (`src-tauri/src/pulse_feed.rs`, the rules in
  `nyx_core::pulse_writer`). `GROKHUB_SHELL_PULSE_NET` points its source,
  page and image fetches at a loopback mock for the smoke tests; any other
  host is ignored.
- Ideas are rows, not cards: a 44 px icon (the same bundled emoji set),
  the title, a grey "I can …" line, and a menu. The first three, by rank,
  lead with no header; the rest sit under Productivity, Financial
  Management, Shopping, Relationships and Health & Fitness, in that order
  (older cards whose words match none go under More ideas last).
- A click on the row is Let's do it: it notes the idea as accepted and puts
  its action in the chat box; nothing is sent until the person sends it, so
  the chat's approvals still apply. The menu also holds More like this (the
  next idea run writes more in its spirit, and the topics it names gain
  weight) and Not interested (the idea goes, its topics lose weight, and it
  is kept as turned down so it does not come back).
- The shell writes its own ideas (`nyx_core::pulse_ideas`, run from
  `pulse_feed.rs` after a feed run, at most once every six hours) from the
  open journal questions, interest topics, recent chats and recent feed
  posts. A written idea retires after 14 days unless it was edited.
- Dismiss, Not this, Love and Accept write the cabin's one-line ledger entry
  to `memory/pulse-ledger.md` (older lines still in MEMORY.md are read too),
  so the next ranking learns from them. Snooze hides
  a card until the next 9 AM local.
- Done for you (Settings → Pulse, off by default) pauses an automation
  that failed 5 runs in a row, and its card has Undo and Stop doing this
  (`src-tauri/src/done_for_you.rs`). A failing automation's card also has
  Pause it. A dismissed
  idea is not added to the cabin's turned-down list (that lives in its
  `config.json`, which the shell does not write), so the cabin's next idea
  pass can offer a reworded copy.
- Rust tests cover the split, each act, the ledger lines and snooze. The
  smoke test writes a post and an idea, checks Love writes the ledger line,
  saves the feed instructions and waits for the writer's post with its
  cached image, opens the lightbox, and deletes a post. The idea writer then
  adds one idea; the smoke checks its menu, that More like this is kept, and
  that a row click fills the chat box without a model call. The web smoke
  shows a post, sends Love, checks the idea menu and a row click.

**3g, computer-use.** The desktop tools moved into a shared
`crates/nyx-desktop` crate (#859). The shell's chat now uses them through
the same hard gate as the cabin (`src-tauri/src/agent.rs`).

- Settings → Let Grok control the desktop is off by default. While it's off,
  the desktop tools aren't offered, and a call is refused with the cabin's
  off message. Turning it on also adds the cabin's desktop line to the
  system prompt.
- Risky steps (delete, send, money, credentials) wait for an OK in every
  approvals mode, Always included. Ordinary steps follow the approvals
  setting. A halt stamp (the cabin's Halt) stops a running prompt.
- Halt stops desktop control and every running prompt at once, the way the
  cabin's tray Halt does (`agent::halt`, `halt_now` in `src-tauri/src/lib.rs`).
  It's a red button in the top bar while desktop control is on or anything
  runs, Ctrl+Alt+H in the window, a Halt item in the tray, and Super+Shift+Esc
  from any app. Super+Shift+Esc is best effort: when another app (the cabin)
  holds it or the desktop has no system-wide keys, Settings → General says so
  and the other three still work. Halt writes the halt stamp, lets go of held
  keys, stops unattended runs, and cancels every chat. A waiting card reads
  "Not run: halted", and the chat says it stopped. Desktop steps stay off until
  the app restarts, as in the cabin. A prompt sent after the Halt still runs.
  Halt only listens and stops; it never types or clicks. Phones and the web
  app don't get it (`halt_desktop` is not in `remote::WEB_COMMANDS`).
- The shell is the crate's host: its config folder, its switch, and on Linux
  the lock-screen and click-target readers in `nyx-desktop/src/screen.rs`
  (the AT-SPI walk now lives in `nyx_core::ATSPI_PY` for both apps).
- Desktop episodes (the cabin's observe, act, verify loop) run in the shell
  (`src-tauri/src/episode.rs`, `ui/src/Episode.tsx`). The "Supervised desktop
  session" switch above the composer (shown while desktop control is on) arms
  the chat; its next messages then run through `nyx_agent::episode`, the
  cabin's own kernel, with the same hard gate and spans (`path E`). A hard-class
  step (delete, send, money, credentials) parks for an OK in every approvals
  mode, Always included; Allow and Deny answer the park file the kernel reads.
  The panel (`episode://event`) lists the steps, the latest screen as a
  thumbnail held in memory only (hidden on a lock screen and while a
  credentials step waits) and Pause, Stop and Halt. Pause stops after the
  step it is on and keeps the session open; Stop ends it and denies every
  waiting card; Halt is the same Halt as everywhere. A finished or stopped
  session disarms the chat. Desktop only: none of it is in
  `remote::WEB_COMMANDS`.
- Cua driver: with desktop control and the cabin's `cuaDriver` flag both on
  (Linux), the shell registers `grokhub-hub --mcp-cua`, found next to the app,
  as the engine's native Cua server (`episode::sync_cua`), and the panel says
  "Using the Cua driver". The shell has no Cua switch of its own; it reads the
  one the cabin saved in `app.json`. Without the hub binary it stays off.
  macOS has no desktop backend yet, so the switch is offered there only
  with the Cua driver on (`capabilities::for_host`).
- Rust tests cover the switch, a refused call while it's off, a typed delete
  that waits in Always and is denied, and an allowed step that runs. The
  smoke test turns the switch on with approvals at Always, has the model
  type a delete, and checks that the card waits, nothing runs, and Deny
  reaches the model as a refusal.
  Halt's Rust tests park a desktop step, halt, and check that the turn ends
  as halted, the step never runs and the stamp is written; a prompt sent after
  the Halt still runs. The smoke test has no Halt walk yet.
  Episodes' Rust tests drive the real session, kernel, gate and span store with
  a scripted model and a fixture driver: two steps observe, act and verify to
  a verified end; a send step waits for an OK in Always and a Deny sends
  nothing; Halt mid-session stops before the next step; Pause keeps it open
  and Stop ends it and denies its cards; an unarmed chat stays a plain turn.
  The smoke test arms the switch, has the mocked model type a delete, checks
  the card waits in Always, that Deny writes the answer, and that Stop ends
  the session.

**3h, chat history.** Chats now survive New chat, a reload and quitting
(`src-tauri/src/history.rs`, `ui/src/History.tsx`).

- The engine already saved every turn to `sessions/<id>.jsonl` in the config
  folder. The History page lists the shell's own chats (ids starting
  `shell-`) under Today, This week and Older, newest first, with a search
  over titles and words in the chat (250 ms after typing stops, at most 200
  rows). A row's menu renames it or deletes it; Delete asks first and stops a
  reply still running in that chat.
- A click opens the chat in Chat: its newest 200 lines, with Show earlier for
  the rest. Tool steps come back as one muted "Tools ran" line, not cards.
  The next message carries the chat on: a new worker resumes the engine from
  the saved turns, as the cabin does.
- The chat open at the last close comes back at launch (`lastChat` in
  `shell.json`); New chat clears it.
- Cabin threads stay on the cabin's own History page, so no session file has
  two writers. History is desktop-only: it isn't in `WEB_COMMANDS`, and a
  browser sees only the chats it started.
- Rust tests cover listing, the transcript with folded tool steps, a second
  worker sending the first turn again, search, rename, delete and that cabin
  sessions stay out. vitest covers the page, its search and delete prompt,
  and Chat reopening the last chat. The smoke test opens History (under More),
  checks a saved chat from the run, searches, and reopens the row in Chat.

**3i, project chat.** Coding happens in Chat with a project attached. The
logic is the `nyx-code` crate (`crates/nyx-code`); the shell wraps it in the
`code_*` commands (`src-tauri/src/commands/code.rs`), which kept their names
when the Code page this phase first shipped was removed (#3046). That page is
described in [the archive](../archive/code-tab.md).

- Desktops only. The capability report's `code` flag is off on phones, and no
  `code_*` command is in `WEB_COMMANDS`.
- Attaching: the composer's Project chip (`ui/src/features/projects`) and the
  palette's **Attach project in Chat** keep the folder with the chat
  (`src-tauri/src/projects/chat.rs`). Saved Code sessions become chats with
  their folder attached at launch (`src-tauri/src/code_sessions.rs`).
- Review surface (no built-in file editor): edit files in an external editor
  and review, accept/reject hunks, keep, undo, or rewind edits through the
  **Changes** card (`/changes` or `/diff`).
- Mentions, picker, and resume: project chats support `@file:rel/path` (with a
  composer file picker and inline `@file:` autocomplete), `@symbol:Name`
  (definition snippets via LSP `workspace/symbol`, `ctags`, or the local code
  graph), and a **Resume session** chip when a checkpoint exists (falling back
  to git repo status otherwise). Typing `@file` without a project shows an
  inline hint to attach one.
- Actions: `ChatActionBar` (`ui/src/features/chat-actions`) has Changes,
  Review, Test and Ship (`/diff` aliases `/changes` and `/commit` aliases
  `/ship`; without a git project, those slash commands show disabled with a
  tooltip). Each adds a card to the chat.
- Places in output: `OutputText` (`ui/src/features/code`) links each
  `path:line` in test and tool output. `code_file_range` and
  `code_open_editor` (`crates/nyx-code/src/locate.rs`) read the lines around it
  or start the person's editor. Neither asks first, and neither opens a path on
  another computer.
- What runs with no confirm: Test, and the agent's own `git push` when the
  push guard lets it through.
- What asks first: Undo of a file, and Ship's Commit, Push and Open PR.
- What is always refused: a push of `main`, of the repo's default branch or
  of a branch protected in Settings → Code; a force-push; deleting a branch;
  a Ship push, or the agent's `git push origin HEAD`, from a detached HEAD;
  a push with no `origin` remote; and the agent
  merging a pull request or merging another branch into a protected one
  (`crates/nyx-code/src/chat_merge.rs`). Updating a protected branch from its
  own upstream runs, and so does bringing in a helper's work. A host other than GitHub is refused
  until it is turned on. A PR opens on GitHub only.
- Git hooks do not run on the app's own push, commit and new-branch calls
  (`nyx_core::git_cmd`). A rejected push is reported, never retried.
- Helpers: `HelperStrip` in Chat shows the chat's helpers with Steer and Stop.
  The Running now page (`ui/src/Agents.tsx`) also lists helper work to merge
  or discard.
- Tests: Rust tests in `crates/nyx-code` cover the push guard, the merge
  guard, the commit and push checks, test runs and the redactors.
  `no_code_tab_command_is_a_web_command` (`src-tauri/src/remote.rs`) fails
  when a `code_*` command is on the web list. vitest covers the chip, the
  action cards, the strip and the Running now page.

Phase 3 met its accept line: risky desktop steps wait for an OK in the Rust
gate tests on all three desktop OSes, and the smoke test confirms it on
Linux and Windows. tauri-driver has no macOS backend, so the smoke test
doesn't run there.

## Phase 4 status

**4a, capability flags.** `src-tauri/src/capabilities.rs` reports what the
running OS supports (`get_capabilities`). Linux, Windows and macOS get
everything. Any other OS (Android, iOS) gets chat, memory, automations and
connectors only.

- The UI hides what the report leaves off: the Pulse tab, Settings → Local
  AI, Let Grok control the desktop, and the tray setting. Until the report
  loads, or if it fails, only the core features show.
- The backend refuses those features too: the Pulse and Local AI commands
  answer "… isn't available on this device.", and the desktop and tray
  switches are saved as off and never reach the agent.

**4b, phone builds.** The shell builds for Android and iOS.

- `run()` is the mobile entry point. The tray, the window restore and
  computer-use are `cfg(desktop)`, and phones never build `nyx-desktop`.
  A phone app has no usable home folder (Android sets none), so at startup
  `HOME` and `GROKHUB_CONFIG` point into the app's data folder.
- Smoke build: `VITE_PHONE_SMOKE=1` and `--features phone-smoke`, which points
  chat at the loopback mock (`PHONE_SMOKE_URL`, a constant because Xcode's
  build drops the job's environment). WebDriver can't reach a
  phone's webview, so the app drives itself (`ui/src/phoneSmoke.ts`). It
  checks that the report hides the desktop features and Pulse isn't shown,
  sends one chat, waits for the mock's reply, and writes `phone-smoke.txt`
  in its data folder. `ui/e2e/phone.mjs` serves the mock, installs and
  launches the app, and reads the report back with `adb run-as` or
  `simctl get_app_container`. Normal builds leave the driver out, and their
  `phone_smoke_report` command refuses.
- The disabled CI workflows define `phone (android)` (an API 34 x86_64
  emulator) and `phone (ios)` (a booted iPhone simulator) jobs; agents should
  not expect them to run on every PR.
- Android credentials seal in the OS Keystore via
  `android-native-keyring-store` (see Phase 1). Sign-in on phones is still
  only mocked in the smoke path so far.

## Phase 5 status

The web app is the same `ui/` build, opened in a browser as a remote for the
desktop shell. The desktop runs the chats, the approvals and the keychain, and
the browser holds no key.

**5a, the web client.**

- `ui/src/transport.ts` is the one seam. Inside the shell it calls Tauri's
  `invoke` and `listen`. In a browser it sends the same commands to the
  paired desktop over HTTP. `api.ts` goes through it, so the pages don't
  change.
- The browser first shows the pairing screen (`ui/src/Pair.tsx`). A pairing
  link `…/#code=<code>` pairs without typing, and the code is taken off the
  address at once.
- The pairing code lives in memory only, never in localStorage,
  sessionStorage, IndexedDB or a cookie. Requests use `credentials: "omit"`.
- **Remember this phone** on the pairing screen is ticked by default. After
  pairing, the browser swaps the code for a long-lived token of its own and
  keeps it in localStorage (`nyx.web.remembered_token`), so a reload connects
  without asking. With the box unticked no new token is saved, and a reload
  asks to pair again. The browser deletes the token when the desktop refuses
  it.
- Anyone who can use a remembered browser can use its token. A pairing link or
  QR code connects at once with the box ticked. So on a shared or borrowed
  device, type the code by hand with the box unticked, or use **Forget** on
  the desktop's Devices page afterwards.
- The web app gets chat (with tool approvals), automations, memory and
  connectors (`WEB` in `api.ts`). Settings shows the desktop's model, folder,
  approvals and whether a key is saved, read-only. Settings and the key are
  changed on the desktop.
- `ui/e2e/web.mjs` is the smoke test. A mocked desktop serves `ui/dist` and
  the API on one origin. Chromium opens the pairing link, sends a chat,
  allows the tool the mock asks for, and gets the reply. It then checks the
  browser stores are empty and that a reload asks to pair again. The mock
  has no `/remember`, so no token is saved there. The Rust tests in
  `src-tauri/src/remote.rs` cover remembered phones. The disabled CI
  workflows define a shell job that runs the smoke test on Linux; agents
  should not expect it to run.

**Remote protocol v1.** The desktop serves the built UI and this API on one
origin, so there's no CORS.

| Request | Auth | Reply |
|---------|------|-------|
| `GET /remote/v1/hello` | none | `{"kind": "grokhub-remote", "version": 1}` |
| `POST /remote/v1/call/<command>`, a JSON body of the command's arguments (the same names as `invoke`) | `Authorization: Bearer <code>` | `{"ok": true, "value": …, "seq": N}` or `{"ok": false, "error": "<message>", "seq": N}`; 401 for a wrong code |
| `POST /remote/v1/remember` | `Authorization: Bearer <code>` | `{"ok": true, "token": "<token>", …}`, or `{"ok": true, "alreadyRemembered": true}` when called with a token |
| `GET /remote/v1/events`, optionally `Last-Event-ID: <id>` | `Authorization: Bearer <code>` | `text/event-stream`; each frame is `id: <n>` then `data: {"event": "chat://event", "payload": …}` |

A remembered phone's token works in place of `<code>` in every row.

Event ids count up from 1. A new stream starts with an id-only frame naming
the newest id. When a stream drops, the page reopens it every second with
`Last-Event-ID` set to the last id it saw, and the desktop first sends every
frame after that id from the last 4,096 it keeps. If the frames it needs are
no longer kept, it sends one `remote://gap` event instead, and the chat says
part of the reply may be missing. A call's `seq` is the newest id once the
command ran, and the page holds the call's result until its stream has
reached that id. So a turn's text is on screen before `send_chat` returns,
even if the stream dropped during the turn.

The desktop answers only the web app's commands: chat (`send_chat`,
`cancel_chat`, `close_chat`), `get_settings`,
automations, memory, connectors and Pulse (`get_pulse`, `pulse_act`,
`pulse_discuss`, `pulse_why`, `get_feed_prompt`, `save_feed_prompt`,
`pulse_image`) and Nyx's picture (`nyx_look`, gated by the desktop's
Adults-only setting). Everything else gets `ok: false`: the key, settings changes,
Local AI and desktop control.

**5b, the desktop side.** Settings → Web access in the shell
(`src-tauri/src/remote.rs`, desktops only: `webAccess` in the capability
report).

- Turning it on serves `ui/dist` (the shell's own embedded UI) and the API
  above over HTTPS on port 4620, with a fresh 48-character pairing code. It listens
  on this computer only, unless LAN access is allowed in Settings; then it
  listens on every interface and Settings shows LAN links too. The code is never
  saved, so turning web access off or quitting GrokHub ends every pairing
  made with it, and the next start needs a new code. A remembered phone
  connects again with its token once web access is back on, as long as it
  opens the same address (a browser stores the token per address).
- After 30 minutes with no paired browser calling, opening a stream or
  getting a chat event, the code is swapped for a new one. That ends every
  stream and forgets the browsers' chats, so each browser pairs again with
  the new code, which Settings shows (it re-reads every 30 seconds). While
  any phone is remembered, the code still changes but open streams and chats
  are kept.
- Remembered phones are listed on the Devices page, up to 16; past that the
  least recently used goes. The desktop saves only a SHA-256 hash of each
  token, in `{config}/web-access/remembered-phones.json`. A token has no
  expiry date. **Forget** ends one phone's token at once. It also closes
  every browser's event stream and web chats; the other browsers stay paired
  and reconnect. Signing out every browser ends all tokens and makes a new
  code.
- The code is compared in constant time. Only the commands listed above run;
  the rest get `ok: false`. Pages carry a strict CSP (`connect-src 'self'`,
  `frame-ancestors 'none'`), `nosniff` and `no-referrer`. Bodies are capped
  at 1 MB, with 32 calls and 8 event streams at once.
- Web chats run with desktop control off, even when the window has it on.
  A browser sees the events of only the chats it started, and can answer,
  stop or close only those, so a chat in the window stays in the window.
- The event stream writes its own chunks and flushes each event, because
  tiny_http's chunked writer holds 8 KB. Turning web access off ends the
  stream, and an open page keeps trying to reconnect. Once web access is back
  on, a remembered page reconnects and any other drops to the pairing screen.
- `ui/e2e/smoke.mjs` gets a web step (`SMOKE_WEB=1`, defined as on in the
  disabled Linux CI workflow jobs). Settings turns web access on in the real shell, and Chromium pairs
  from the localhost link and chats through the shell's engine and the mock
  model. The step checks that the web chat got no desktop tools while
  desktop control was on, that `set_api_key` is refused, and that turning
  it off stops the server.
- HTTPS on the LAN (`src-tauri/src/remote_tls.rs`). Port 4620 is TLS
  (rustls, ring) with a self-signed certificate for `localhost`,
  `127.0.0.1` and the LAN address. The certificate is made with rcgen,
  saved under `{config}/web-access/` (the key is mode 0600), and reused
  while the hosts stay the same, so a browser that accepted it once doesn't
  warn again. Each TLS connection is decrypted and passed to the plain
  server, which listens on a random loopback port only. Settings shows the
  HTTPS LAN link, the loopback `http://127.0.0.1:<port>` link and the
  certificate's SHA-256 fingerprint, so the user can check it against the
  browser's certificate viewer before continuing past the warning. A paired
  browser can still approve file changes and commands, so web access stays
  a Preview.

## Phase 6 status

- `cargo xtask bump` keeps the shell in step with `VERSION`: the
  `grokhub-shell` crate in `src-tauri/Cargo.toml`, the bundle `version` in
  `src-tauri/tauri.conf.json`, and every grokhub-* entry in
  `src-tauri/Cargo.lock` (nyx-desktop and grokhub-shell were missing).
  `--check` fails when any copy drifts. The shell moved from 0.1.0 to the
  cabin's 3.1.0 so the two report one version.
- Each new `CHANGELOG.md` section gets a `Shell (Tauri)` artifact line:
  `grokhub-shell-vX.Y.Z-linux-amd64.deb` and `.AppImage`,
  `GrokHub-Shell-Setup-X.Y.Z.exe`, and `grokhub-shell-vX.Y.Z-macos-arm64.dmg`.
- `release.yml` (approved 2026-10-25) builds the bundles on Linux, Windows
  and macOS in `shell-bundles`, renames them with
  `scripts/name-shell-bundles.sh`, and `publish` adds them to `SHA256SUMS`
  (minisign-signed) and to every release and beta pre-release. The .dmg and
  setup .exe aren't code-signed yet.
