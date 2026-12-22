#!/usr/bin/env bash
# Refresh ~/.local desktop entry + optional hub unit after a user install.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
AGENT=0
NOW=0

for arg in "$@"; do
  case "$arg" in
    --agent|--hub) AGENT=1 ;;
    --now) NOW=1 ;;
    -h|--help)
      echo "usage: $0 [--hub] [--now]"
      exit 0
      ;;
  esac
done

if [[ ! -x "$PREFIX/bin/nyx-agent" ]]; then
  echo "error: $PREFIX/bin/nyx-agent missing — run ./scripts/install.sh --user" >&2
  exit 1
fi

esc_prefix="${PREFIX//\\/\\\\}"
esc_prefix="${esc_prefix//&/\\&}"
esc_prefix="${esc_prefix//|/\\|}"
sed -e "s|^Exec=nyx-agent\\( %u\\)\\?\$|Exec=${esc_prefix}/bin/nyx-agent %u|" \
    -e "s|^TryExec=nyx-agent\$|TryExec=${esc_prefix}/bin/nyx-agent|" \
    "$ROOT/packaging/nyx-agent.desktop" \
  | install -Dm644 /dev/stdin "$PREFIX/share/applications/nyx-agent.desktop"
# Drop retired menu entries if a prior sync left them behind.
rm -f "$PREFIX/share/applications/grokhub.desktop" "$PREFIX/share/applications/grokhub-shell.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

if [[ "$AGENT" -eq 1 ]]; then
  install -Dm644 "$ROOT/packaging/systemd/nyx-hub.service" \
    "$HOME/.config/systemd/user/nyx-hub.service"
  systemctl --user daemon-reload
  if [[ "$NOW" -eq 1 ]]; then
    systemctl --user enable --now nyx-hub.service
  else
    systemctl --user enable nyx-hub.service
  fi
fi

echo "desktop entry: $PREFIX/share/applications/nyx-agent.desktop"
