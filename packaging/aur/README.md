# Nyx Agent — Arch Linux packaging

Nyx Agent is built with Tauri. The desktop app and the LAN hub, built from source. No Electron.

## From a clone

```bash
sudo pacman -S --needed git rustup base-devel pkgconf nodejs npm webkit2gtk-4.1 libayatana-appindicator alsa-lib
rustup default stable
git clone https://github.com/blackviperxiii-ui/GrokHub.git
cd GrokHub
./scripts/install.sh --user --from-source
nyx-agent
```

`install.sh --user --from-source` builds and installs the desktop app and hub. First launch is Get Started, which signs in with SuperGrok OAuth.

## makepkg (system)

`packaging/PKGBUILD` builds the clone it sits in:

```bash
cd packaging
makepkg -si
```

`packaging/aur/PKGBUILD` builds the release tag `v<pkgver>` from GitHub. Both run the same steps as `install.sh`: `cargo build -p nyx-hub`, `npm ci --prefix ui`, then `tauri build --no-bundle`. `build()` needs the network for cargo and npm downloads.

After editing the AUR `PKGBUILD` recipe (depends, desc, …), refresh the committed `.SRCINFO`:

```bash
python3 scripts/aur-srcinfo.py --write
```

`cargo xtask bump` rewrites the `.SRCINFO` `pkgver` and source tag with the PKGBUILD; ci-guards fails when they drift.

For on-device models, install optional `llama-cpp` from extra (`pacman -S llama-cpp`) so `llama-server` is on PATH, or use the in-app engine download in Settings.

## Layout

| Path | Role |
|------|------|
| `/usr/bin/nyx-agent` | Desktop app |
| `/usr/bin/nyx-hub` | Standalone LAN hub |
| `/usr/bin/grokhub` | Renamed-binary shim: forwards `--mcp-*`, `--doctor` and the other headless flags to `nyx-hub` |
| `/usr/share/applications/nyx-agent.desktop` | App menu |
| `/usr/lib/systemd/user/nyx-hub.service` | Old standalone hub unit. Use `nyx-agent --install-fleet-service` to keep paired computers connected. |
| `~/.config/NyxAgent` | Config + memory (`app.json`, `projects.json`, `secrets.json`) |
