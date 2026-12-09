#!/usr/bin/env bash
# Remove Nyx Agent from this user account: stop services, wipe data, then
# remove common install locations (AppImage, ~/.local bin, /Applications).
#
# Usage:
#   ./scripts/uninstall.sh           # wipe data + remove common binaries/app
#   ./scripts/uninstall.sh --data    # wipe data only (keep the app files)
#
# A custom files folder from Settings → Storage is left alone. Override dirs
# via NYX_CONFIG / GROKHUB_CONFIG are wiped when they still live under the
# default ~/.config/NyxAgent tree; a custom env path outside that tree is
# left alone (say so if you used one).
set -euo pipefail

SELF="${BASH_SOURCE[0]:-}"
ROOT=""
if [[ -n "$SELF" && -f "$SELF" ]]; then
  ROOT="$(cd "$(dirname "$SELF")/.." && pwd)"
fi

DATA_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --data) DATA_ONLY=1 ;;
    -h|--help)
      sed -n '2,14p' "$0"
      exit 0
      ;;
    *)
      echo "usage: $0 [--data]" >&2
      exit 2
      ;;
  esac
done

USERDATA=""
for candidate in \
  ${ROOT:+"$ROOT/scripts/uninstall-userdata.sh"} \
  "$(dirname "$0")/uninstall-userdata.sh" \
  /usr/lib/nyx-agent/uninstall-userdata.sh \
  /usr/share/grokhub/uninstall-userdata.sh
do
  [[ -n "$candidate" && -f "$candidate" ]] || continue
  USERDATA="$candidate"
  break
done
if [[ -z "$USERDATA" ]]; then
  echo "error: uninstall-userdata.sh not found (tried repo, /usr/lib/nyx-agent, beside this script)" >&2
  exit 1
fi
bash "$USERDATA"

if [[ "$DATA_ONLY" -eq 1 ]]; then
  echo "Nyx Agent user data removed."
  exit 0
fi

HOME_DIR="${HOME:-/home/user}"
PREFIX="${PREFIX:-$HOME_DIR/.local}"

rm_f() {
  [[ -e "$1" || -L "$1" ]] && rm -f -- "$1" || true
}

rm_rf() {
  [[ -e "$1" || -L "$1" ]] && rm -rf -- "$1" || true
}

# User installs put binaries in ~/.local/bin on Linux and macOS alike.
rm_f "$PREFIX/bin/nyx-agent"
rm_f "$PREFIX/bin/nyx-hub"
rm_f "$PREFIX/bin/grokhub"
rm_f "$PREFIX/bin/nyx-agent-uninstall"

case "$(uname -s)" in
  Darwin)
    rm_rf "/Applications/Nyx Agent.app"
    rm_rf "$HOME_DIR/Applications/Nyx Agent.app"
    ;;
  *)
    # User-installed AppImage copies (common names from releases / install.sh).
    shopt -s nullglob
    for appimage in \
      "$HOME_DIR/Applications"/Nyx*.AppImage \
      "$HOME_DIR/Applications"/nyx-agent*.AppImage \
      "$HOME_DIR/Downloads"/nyx-agent*.AppImage \
      "$PREFIX/bin"/nyx-agent*.AppImage
    do
      rm_f "$appimage"
    done
    shopt -u nullglob
    ;;
esac

echo "Nyx Agent removed for this user (app files + data)."
echo "Package installs: use your package manager (apt purge / pacman -R) instead."
