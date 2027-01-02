#!/usr/bin/env bash
# Remove Nyx Agent from this user account: stop services, wipe data, then
# remove common install locations (AppImage, ~/.local bin, /Applications).
#
# Usage:
#   ./scripts/uninstall.sh              # wipe data (defaults) + remove binaries/app
#   ./scripts/uninstall.sh --data       # wipe data only (keep the app files)
#   ./scripts/uninstall.sh --keep-models
#   ./scripts/uninstall.sh --keep-projects
#
# User-content flags are forwarded to uninstall-userdata.sh (both delete by
# default). A custom files folder from Settings → Storage is left alone.
# Override dirs via NYX_CONFIG / GROKHUB_CONFIG are wiped when they still live
# under the default ~/.config/NyxAgent tree; a custom env path outside that
# tree is left alone. scripts/install.sh carries a copy of this file.
set -euo pipefail

SELF="${BASH_SOURCE[0]:-}"
ROOT=""
if [[ -n "$SELF" && -f "$SELF" ]]; then
  ROOT="$(cd "$(dirname "$SELF")/.." && pwd)"
fi

DATA_ONLY=0
USERDATA_ARGS=()
for arg in "$@"; do
  case "$arg" in
    --data) DATA_ONLY=1 ;;
    --keep-models|--keep-projects|--delete-models|--delete-projects)
      USERDATA_ARGS+=("$arg")
      ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *)
      echo "usage: $0 [--data] [--keep-models] [--keep-projects]" >&2
      exit 2
      ;;
  esac
done

HOME_DIR="${HOME:-/home/user}"
PREFIX="${PREFIX:-$HOME_DIR/.local}"
export PREFIX

# scripts/install.sh replaces this lookup with a bundled copy.
# BEGIN userdata lookup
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
bash "$USERDATA" ${USERDATA_ARGS[@]+"${USERDATA_ARGS[@]}"}
# END userdata lookup

if [[ "$DATA_ONLY" -eq 1 ]]; then
  echo "Nyx Agent user data removed."
  exit 0
fi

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
rm_f "$PREFIX/share/applications/nyx-agent.desktop"

case "$(uname -s)" in
  Darwin)
    rm_rf "/Applications/Nyx Agent.app"
    rm_rf "$HOME_DIR/Applications/Nyx Agent.app"
    ;;
  *)
    # Only this app's release AppImage names (not a broad Nyx* wildcard).
    shopt -s nullglob
    for appimage in \
      "$HOME_DIR/Applications"/nyx-agent-v*-linux-amd64.AppImage \
      "$HOME_DIR/Applications"/grokhub-shell-v*-linux-amd64.AppImage \
      "$HOME_DIR/Downloads"/nyx-agent-v*-linux-amd64.AppImage \
      "$HOME_DIR/Downloads"/grokhub-shell-v*-linux-amd64.AppImage \
      "$PREFIX/bin"/nyx-agent-v*-linux-amd64.AppImage \
      "$PREFIX/bin"/grokhub-shell-v*-linux-amd64.AppImage
    do
      rm_f "$appimage"
    done
    shopt -u nullglob
    ;;
esac

echo "Nyx Agent removed for this user (app files + data)."
echo "Package installs: use your package manager (apt remove/purge / pacman -R) instead."
# Bash reads scripts as it goes; stop here now that this file may be gone.
exit 0
