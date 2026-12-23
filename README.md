# Nyx Agent

[![CI](https://github.com/blackviperxiii-ui/GrokHub/actions/workflows/ci.yml/badge.svg)](https://github.com/blackviperxiii-ui/GrokHub/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/blackviperxiii-ui/GrokHub)](https://github.com/blackviperxiii-ui/GrokHub/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Local-first Grok desktop assistant for Windows and Linux with permission-gated tools and on-device memory.

Nyx Agent (formerly Loadout and GrokHub) is built with Tauri. It runs on your computer from the system tray so Grok can help with coding, research, files, terminal commands, and desktop apps without giving up local control or privacy. Chats, memory, and credentials stay on your machine, and high-impact actions always wait at an approval gate for your confirmation.

## Table of Contents

- [Features](#features)
- [Getting Started](#getting-started)
  - [Install a Release](#install-a-release)
  - [Build from Source](#build-from-source)
- [Usage](#usage)
  - [First Launch](#first-launch)
  - [CLI and Launch Modes](#cli-and-launch-modes)
  - [Beta Channel](#beta-channel)
  - [Development Checks](#development-checks)
- [Configuration](#configuration)
- [Architecture](#architecture)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [License](#license)

## Features

- **Native agent loop and Code tab** — Multi-step coding, file editing, integrated PTY terminal, and research powered by Nyx Agent's Rust engine ([`crates/nyx-agent`](crates/nyx-agent) and [`crates/nyx-code`](crates/nyx-code)).
- **Permission-gated desktop and shell tools** — Configurable approval modes (`Ask`, `Auto`, `Always`) and mandatory confirmation cards before spending money, sending messages, deleting files, or touching credentials.
- **Pulse** — Personal feed and proactive cards surfacing local watch alerts, PC health checks, Steam game news, daily briefs, and one-tap suggestions.
- **Automations and loops** — Natural-language scheduled jobs (such as `"every weekday at 9am ..."`) and recurring interval checks driven by a background heartbeat.
- **Local memory and optional on-device AI** — Persistent notes (`MEMORY.md` and the `amr/` SQLite FTS5 graph store) plus optional local model fallback when offline or handling sensitive data.
- **Voice, Imagine, and device sync** — Open-mic voice sessions with spoken replies, Grok Imagine image and video generation, LAN sync via `nyx-hub`, and paired browser web access.
- **Privacy first** — No telemetry; chats, memory, and keys stay on your computer. See [PRIVACY.md](PRIVACY.md).

## Getting Started

### Install a Release

Download the installer or bundle for your platform from the [latest GitHub release](https://github.com/blackviperxiii-ui/GrokHub/releases/latest):

- **Windows (x86_64):** download and run the `Nyx-Agent-Setup` installer (`Nyx-Agent-Setup-*.exe`).
- **Linux (x86_64):** download the `.AppImage` or `.deb` (`nyx-agent-v*-linux-amd64.AppImage` or `.deb`).
- **macOS (Apple silicon):** download `nyx-agent-v*-macos-arm64.dmg` from tagged or nightly releases (unsigned; right-click the app and choose **Open** on first launch).

Windows builds and installers are Authenticode-signed with Azure Trusted Signing, and macOS builds are unsigned and notarization-free (right-click and choose **Open** on first launch).

Every release includes `SHA256SUMS` and `SHA256SUMS.minisig` signed with [`packaging/minisign.pub`](packaging/minisign.pub):

```bash
minisign -V -p packaging/minisign.pub -m SHA256SUMS
sha256sum -c SHA256SUMS --ignore-missing
```

### Build from Source

Prerequisites:

- **Rust `stable` toolchain** (pinned in [`rust-toolchain.toml`](rust-toolchain.toml))
- **Node.js** (`>= 22.22.2`) and `npm` (for the shell UI in [`ui/`](ui))
- **Linux system libraries:**
  - Arch / CachyOS:
    ```bash
    sudo pacman -S --needed git rustup base-devel pkgconf nodejs npm webkit2gtk-4.1 gtk3 libxkbcommon libxkbcommon-x11 ffmpeg alsa-utils
    ```
  - Debian / Ubuntu:
    ```bash
    sudo apt-get install -y git pkg-config nodejs npm libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libgtk-3-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgl1-mesa-dev libwayland-dev libasound2-dev
    ```

Install the prebuilt app with nothing to compile (Linux x86_64 gets the self-updating AppImage in `~/.local/bin/nyx-agent`, an Apple silicon Mac gets the app in `~/Applications`). The script checks `SHA256SUMS` against the release's minisign key, and the download against `SHA256SUMS`, before it installs anything:

```bash
curl -fsSL https://raw.githubusercontent.com/blackviperxiii-ui/GrokHub/main/scripts/install.sh | bash
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/blackviperxiii-ui/GrokHub/main/scripts/install.ps1 | iex
```

Or build from a clone on Linux (`~/.local/bin/nyx-agent` and `~/.local/bin/nyx-hub`; the packages above are needed only for this):

```bash
git clone https://github.com/blackviperxiii-ui/GrokHub.git
cd GrokHub
./scripts/install.sh --user --from-source
```

Build the Tauri desktop shell directly on Linux, Windows, or macOS:

```bash
node scripts/stage-hub-sidecar.mjs   # stages nyx-hub on Windows and macOS; no-op on Linux
npm ci --prefix ui
ui/node_modules/.bin/tauri build -- --locked
```

## Usage

### First Launch

Launch `nyx-agent` (or open **Nyx Agent** from your system launcher). The first screen is **Welcome to Nyx Agent** with **Get started** or **Not now**: Get started sets up the PC helpers and downloads a local model in the background, with no sign-in prompt. To use a hosted model later, connect your SuperGrok account in **Settings → Account** via device-code OAuth, or configure an xAI API key. Closing the window keeps Nyx Agent running in the system tray so scheduled jobs, Pulse watches, and updates continue in the background.

### CLI and Launch Modes

```bash
nyx-agent                                         # launch the Tauri desktop app
nyx-agent --autostart                             # start in the tray when Close to tray is on (also --agent, --tray)
nyx-hub --oauth                                   # SuperGrok device-code sign-in
nyx-hub --doctor                                  # check tools and config health
ui/node_modules/.bin/tauri dev                    # run the desktop app from source (after npm ci --prefix ui)
GROKHUB_HUB_PORT=18766 cargo run -p nyx-hub   # run the standalone LAN sync hub
```

### Beta Channel

- **In the app:** switch to **Beta** in **Settings → About → Updates**. The Windows installer, the AppImage, the `.deb` (it asks for your password to install the new package) and the Mac app then install the newest signed beta pre-release. Per-merge betas carry no Mac build, so a Mac waits for the next tagged or nightly one. An AUR or clone install keeps the choice and updates outside the app. You can switch back to stable anytime.
- **From a Linux source clone:**
  ```bash
  ./scripts/install.sh --user --from-source --channel beta     # track origin/beta, build, and install
  ./scripts/install.sh --user --from-source --channel stable   # switch back to origin/main
  ```

### Development Checks

Run tests and linters with an isolated config directory so local runs do not touch `~/.config/NyxAgent`:

```bash
GROKHUB_CONFIG="$(mktemp -d)" cargo test --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
npm ci --prefix ui
npm --prefix ui run lint
npm --prefix ui test
npm --prefix ui run build
cargo test --manifest-path src-tauri/Cargo.toml --locked
```

## Configuration

- **Config directory:** `~/.config/NyxAgent` on Linux (override with `GROKHUB_CONFIG`; migrates from `~/.config/GrokHub`), holding `shell.json`, `app.json`, `automations.json`, `loops.json`, `objectives.json`, `memory/MEMORY.md`, and `amr/`.
- **Credentials:** stored in the OS keychain (`NyxAgent` / legacy `GrokHub` service) and `secrets.json` (`0600` permissions on Unix, user-only DACL on Windows). Nyx Agent never reads, copies, or modifies `~/.grok/auth.json`.
- **Feature switches:** optional `<name>.toml` files in the config directory (such as `compaction.toml` and `history_trim.toml`); malformed keys fall back to defaults and surface in `--doctor`.

## Architecture

| Path | Role |
|------|------|
| [`src-tauri/`](src-tauri) | Tauri 2 desktop and mobile shell workspace (`nyx-shell`, bin `nyx-agent`) |
| [`ui/`](ui) | React 19, TypeScript, and Vite frontend (`grokhub-shell-ui`) |
| [`crates/nyx-core/`](crates/nyx-core) | Shared config, `amr` memory store, model router, HTTP facade, and slash parser |
| [`crates/nyx-agent/`](crates/nyx-agent) | Native agent loop, tool execution, approval gate, and model clients |
| [`crates/nyx-code/`](crates/nyx-code) | Code tab backend (repository view, file operations, PTY terminal, and push guard) |
| [`crates/nyx-desktop/`](crates/nyx-desktop) | Desktop computer-use and MCP server tools |
| [`crates/nyx-hub/`](crates/nyx-hub) | Standalone LAN `/v1` sync and pairing hub (`nyx-hub`) |
| [`crates/nyx-proto/`](crates/nyx-proto) | Portable wire types (`wasm32`-compatible, no I/O) |
| [`crates/nyx-fps-probe/`](crates/nyx-fps-probe) | Lightweight frame-rate probe binary (`nyx-agent-fps-probe`) |
| [`xtask/`](xtask) | Release version lockstep and changelog tooling (`cargo xtask bump --check`) |

## Documentation

- [docs/REFERENCE.md](docs/REFERENCE.md) — Complete user, CLI, slash-command, and settings reference
- [docs/cross-platform/README.md](docs/cross-platform/README.md) — Tauri 2 + React + TypeScript shell architecture and smoke tests
- [docs/compass/README.md](docs/compass/README.md) — Short module maps for each crate and subsystem
- [PRIVACY.md](PRIVACY.md) — Privacy policy and on-device model routing rules
- [CHANGELOG.md](CHANGELOG.md) — Release notes history

## Contributing

Contributions and pull requests target the `beta` branch (`main` is promotion-only). Before opening a pull request:

1. Read [CONTRIBUTING.md](CONTRIBUTING.md) and the module map in [`docs/compass/README.md`](docs/compass/README.md).
2. Add a release-note fragment under [`changelog.d/`](changelog.d/README.md) rather than editing `CHANGELOG.md` or version files.
3. Run the repository guards and personal-info check locally:
   ```bash
   bash scripts/ci-guards.sh
   python3 scripts/pii-guard/pii_guard.py origin/beta
   ```

## License

Licensed under the MIT License (`SPDX-License-Identifier: MIT`). See [LICENSE](LICENSE) for the full license text.
