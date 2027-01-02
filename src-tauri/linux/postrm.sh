#!/bin/sh
# Deb postrm: wipe user data on purge only; a plain remove keeps it. By purge
# time /usr/lib/nyx-agent/uninstall-userdata.sh is gone, so this embeds a
# copy of scripts/uninstall-userdata.sh.
# Non-interactive purge follows the defaults (delete models + projects).
set -e

case "$1" in
  purge)
    WIPE="$(mktemp)"
    # shellcheck disable=SC2064
    trap 'rm -f "$WIPE"' EXIT INT HUP TERM
    cat >"$WIPE" <<'UNINSTALL_USERDATA_EOF'
#!/usr/bin/env bash
# Wipe Nyx Agent user data (conversations, settings, caches, services, keychain).
# Shared by the .deb purge, the Arch opt-in wipe, and scripts/uninstall.sh.
#
# Always removes the app's own config/runtime data. User-content folders are
# optional (both on by default):
#   --keep-models / NYX_KEEP_MODELS=1      keep ~/NyxAgent/models and ~/GrokHub/models
#   --keep-projects / NYX_KEEP_PROJECTS=1  keep *-Work and Documents trees
#   --delete-models / --delete-projects    force delete (default)
# An empty file named keep-models or keep-projects in ~/.config/NyxAgent does
# the same as the variable, and survives sudo.
#
# Does not remove a custom files folder the user picked in Settings → Storage.
# Safe to run when nothing is installed; missing paths are ignored.
# src-tauri/linux/postrm.sh and scripts/install.sh carry copies of this file;
# update them with it.
set -euo pipefail

HOME_DIR="${HOME:-/home/user}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME_DIR/.config}"
DATA_HOME="${XDG_DATA_HOME:-$HOME_DIR/.local/share}"
CACHE_HOME="${XDG_CACHE_HOME:-$HOME_DIR/.cache}"
STATE_HOME="${XDG_STATE_HOME:-$HOME_DIR/.local/state}"

INTERNAL_ID="NyxAgent"
LEGACY_INTERNAL_ID="GrokHub"
BUNDLE_ID="dev.nyxagent.shell"
LEGACY_BUNDLE_ID="dev.grokhub.shell"
PRODUCT="Nyx Agent"
LEGACY_PRODUCTS=("Loadout" "GrokHub Shell" "GrokHub")
KEYCHAIN_SERVICES=("NyxAgent" "GrokHub" "NyxAgent provider keys" "GrokHub provider keys")

has_marker() {
  [[ -e "$CONFIG_HOME/$INTERNAL_ID/$1" || -e "$CONFIG_HOME/$LEGACY_INTERNAL_ID/$1" ]]
}

DELETE_MODELS=1
DELETE_PROJECTS=1
# Env and markers first (apt purge has no flags); CLI flags below can override.
if [[ "${NYX_KEEP_MODELS:-}" == "1" ]] || has_marker keep-models; then DELETE_MODELS=0; fi
if [[ "${NYX_KEEP_PROJECTS:-}" == "1" ]] || has_marker keep-projects; then DELETE_PROJECTS=0; fi

usage() {
  sed -n '2,14p' "$0"
}

for arg in "$@"; do
  case "$arg" in
    --keep-models) DELETE_MODELS=0 ;;
    --keep-projects) DELETE_PROJECTS=0 ;;
    --delete-models) DELETE_MODELS=1 ;;
    --delete-projects) DELETE_PROJECTS=1 ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "usage: $0 [--keep-models] [--keep-projects] [--delete-models] [--delete-projects]" >&2
      exit 2
      ;;
  esac
done

rm_rf() {
  local path="$1"
  if [[ -e "$path" || -L "$path" ]]; then
    rm -rf -- "$path"
  fi
}

stop_linux_units() {
  command -v systemctl >/dev/null 2>&1 || return 0
  local unit
  for unit in nyx-hub.service nyx-automations.service nyx-fleet.service grokhub.service; do
    systemctl --user disable --now "$unit" 2>/dev/null || true
    rm_rf "$CONFIG_HOME/systemd/user/$unit"
  done
  systemctl --user daemon-reload 2>/dev/null || true
}

stop_macos_agents() {
  local label
  for label in "${BUNDLE_ID}.automations" "${BUNDLE_ID}.fleet"; do
    launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
    launchctl unload "$HOME_DIR/Library/LaunchAgents/${label}.plist" 2>/dev/null || true
    rm_rf "$HOME_DIR/Library/LaunchAgents/${label}.plist"
  done
}

kill_app_processes() {
  # Best-effort: only exact install paths and exact process names — never a
  # broad -f match that would kill an editor open on a grokhub path.
  command -v pkill >/dev/null 2>&1 || return 0
  local bin escaped name
  for bin in \
    "$HOME_DIR/.local/bin/nyx-agent" \
    "$HOME_DIR/.local/bin/nyx-hub" \
    "$HOME_DIR/.local/bin/grokhub" \
    /usr/bin/nyx-agent \
    /usr/bin/nyx-hub \
    /usr/bin/grokhub \
    /usr/lib/nyx-agent/nyx-agent \
    /usr/lib/nyx-agent/nyx-hub
  do
    escaped=$(printf '%s' "$bin" | sed 's/[][(){}.^$|*+?\\]/\\&/g')
    pkill -f "^${escaped}( |$)" 2>/dev/null || true
  done
  for name in nyx-agent nyx-hub grokhub-shell grokhub-hub Loadout grokhub; do
    pkill -x "$name" 2>/dev/null || true
  done
}

wipe_app_owned() {
  rm_rf "$CONFIG_HOME/$INTERNAL_ID"
  rm_rf "$CONFIG_HOME/$LEGACY_INTERNAL_ID"
  rm_rf "$CONFIG_HOME/${LEGACY_INTERNAL_ID}.pre-nyx-backup"
  rm_rf "$DATA_HOME/$BUNDLE_ID"
  rm_rf "$DATA_HOME/$LEGACY_BUNDLE_ID"
  rm_rf "$CACHE_HOME/$BUNDLE_ID"
  rm_rf "$CACHE_HOME/$LEGACY_BUNDLE_ID"
  rm_rf "$STATE_HOME/$BUNDLE_ID"
  rm_rf "$STATE_HOME/$LEGACY_BUNDLE_ID"
}

# Only the folders the app writes there: ~/GrokHub is also where a source
# checkout cloned from the home folder lands.
wipe_models() {
  [[ "$DELETE_MODELS" -eq 1 ]] || return 0
  local dir
  for dir in "$HOME_DIR/$INTERNAL_ID" "$HOME_DIR/$LEGACY_INTERNAL_ID"; do
    rm_rf "$dir/models"
    rm_rf "$dir/recordings"
    rmdir -- "$dir" 2>/dev/null || true
  done
}

wipe_projects() {
  [[ "$DELETE_PROJECTS" -eq 1 ]] || return 0
  rm_rf "$HOME_DIR/${INTERNAL_ID}-Work"
  rm_rf "$HOME_DIR/${LEGACY_INTERNAL_ID}-Work"
  local docs="${XDG_DOCUMENTS_DIR:-$HOME_DIR/Documents}"
  rm_rf "$docs/$PRODUCT"
  local name
  for name in "${LEGACY_PRODUCTS[@]}"; do
    rm_rf "$docs/$name"
  done
}

wipe_linux_desktop_entries() {
  rm_rf "$CONFIG_HOME/autostart/${PRODUCT}.desktop"
  rm_rf "$CONFIG_HOME/autostart/Loadout.desktop"
  rm_rf "$DATA_HOME/applications/nyx-agent.desktop"
  rm_rf "$DATA_HOME/applications/nyx-agent-dev.desktop"
  rm_rf "$DATA_HOME/applications/nyx-hub.desktop"
  rm_rf "$DATA_HOME/applications/grokhub.desktop"
  rm_rf "$DATA_HOME/applications/grokhub-shell.desktop"
  command -v update-desktop-database >/dev/null 2>&1 && \
    update-desktop-database "$DATA_HOME/applications" 2>/dev/null || true
}

wipe_macos_support() {
  rm_rf "$HOME_DIR/Library/Application Support/$BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Application Support/$LEGACY_BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Application Support/$INTERNAL_ID"
  rm_rf "$HOME_DIR/Library/Application Support/$LEGACY_INTERNAL_ID"
  rm_rf "$HOME_DIR/Library/Caches/$BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Caches/$LEGACY_BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/WebKit/$BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/WebKit/$LEGACY_BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Logs/$BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Logs/$LEGACY_BUNDLE_ID"
  rm_rf "$HOME_DIR/Library/Saved Application State/${BUNDLE_ID}.savedState"
  rm_rf "$HOME_DIR/Library/Saved Application State/${LEGACY_BUNDLE_ID}.savedState"
}

# Run a command that may wait on a keychain prompt, for a minute at most.
bounded() {
  if command -v timeout >/dev/null 2>&1; then
    timeout 60 "$@" </dev/null
  else
    "$@" </dev/null
  fi
}

# runuser and su start with no session bus; find this user's.
find_session_bus() {
  [[ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]] || return 0
  local run="${XDG_RUNTIME_DIR:-}"
  if [[ -z "$run" ]] && command -v id >/dev/null 2>&1; then
    run="/run/user/$(id -u)"
  fi
  if [[ -n "$run" && -S "$run/bus" ]]; then
    export XDG_RUNTIME_DIR="$run" DBUS_SESSION_BUS_ADDRESS="unix:path=$run/bus"
  fi
}

# The app clears every entry under its services through its own keychain
# code. `--version` makes a build too old for the flag print and leave.
# NYX_APP_BIN, when set, names the only binary to try (empty: none).
wipe_keychain_with_app() {
  local bin out
  local -a bins=()
  if [[ -n "${NYX_APP_BIN+set}" ]]; then
    bins=("$NYX_APP_BIN")
  else
    bins=(
      "${PREFIX:-$HOME_DIR/.local}/bin/nyx-agent"
      "$HOME_DIR/.local/bin/nyx-agent"
      /usr/bin/nyx-agent
      "$HOME_DIR/Applications/$PRODUCT.app/Contents/MacOS/nyx-agent"
      "/Applications/$PRODUCT.app/Contents/MacOS/nyx-agent"
    )
  fi
  for bin in "${bins[@]}"; do
    [[ -n "$bin" && -f "$bin" && -x "$bin" ]] || continue
    out="$(bounded "$bin" --wipe-keychain --version 2>/dev/null)" || continue
    [[ "$out" == *"keychain wiped"* ]] && return 0
  done
  return 1
}

# Secret Service over D-Bus, for a purge with no app and no secret-tool left.
# Prints the reply; the callers pick the object paths out of it.
secrets_search() {
  if command -v busctl >/dev/null 2>&1; then
    busctl --user --timeout=10 call org.freedesktop.secrets /org/freedesktop/secrets \
      org.freedesktop.Secret.Service SearchItems 'a{ss}' 1 service "$1" 2>/dev/null
  else
    gdbus call --session --timeout 10 -d org.freedesktop.secrets -o /org/freedesktop/secrets \
      -m org.freedesktop.Secret.Service.SearchItems "{'service': '$1'}" 2>/dev/null
  fi
}

secrets_delete() {
  if command -v busctl >/dev/null 2>&1; then
    busctl --user --timeout=10 call org.freedesktop.secrets "$1" \
      org.freedesktop.Secret.Item Delete >/dev/null 2>&1
  else
    gdbus call --session --timeout 10 -d org.freedesktop.secrets -o "$1" \
      -m org.freedesktop.Secret.Item.Delete >/dev/null 2>&1
  fi
}

wipe_keychain_dbus() {
  command -v busctl >/dev/null 2>&1 || command -v gdbus >/dev/null 2>&1 || return 1
  local service reply item
  for service in "${KEYCHAIN_SERVICES[@]}"; do
    reply="$(secrets_search "$service")" || return 1
    reply="${reply//[\"\'\[\],()]/ }"
    for item in $reply; do
      [[ "$item" == /?* ]] || continue
      secrets_delete "$item" || true
    done
  done
}

wipe_keychain_linux() {
  wipe_keychain_with_app && return 0
  local service
  if command -v secret-tool >/dev/null 2>&1; then
    for service in "${KEYCHAIN_SERVICES[@]}"; do
      bounded secret-tool clear service "$service" 2>/dev/null || true
    done
  else
    wipe_keychain_dbus || true
  fi
}

wipe_keychain_macos() {
  wipe_keychain_with_app && return 0
  command -v security >/dev/null 2>&1 || return 0
  local service n
  for service in "${KEYCHAIN_SERVICES[@]}"; do
    # Each call removes one entry; the cap guards against a loop that never ends.
    n=0
    while [[ "$n" -lt 1000 ]] && security delete-generic-password -s "$service" >/dev/null 2>&1; do
      n=$((n + 1))
    done
  done
}

main() {
  local os=Linux
  if command -v uname >/dev/null 2>&1; then os="$(uname -s)"; fi
  case "$os" in
    Darwin)
      stop_macos_agents
      kill_app_processes
      wipe_keychain_macos
      wipe_app_owned
      wipe_models
      wipe_projects
      wipe_macos_support
      ;;
    *)
      find_session_bus
      stop_linux_units
      kill_app_processes
      wipe_keychain_linux
      wipe_app_owned
      wipe_models
      wipe_projects
      wipe_linux_desktop_entries
      ;;
  esac
}

main
UNINSTALL_USERDATA_EOF
    chmod 0444 "$WIPE" || true

    run_wipe() {
      name="$1"
      home="$2"
      if [ -z "$home" ] || [ ! -d "$home" ]; then
        return 0
      fi
      if command -v runuser >/dev/null 2>&1; then
        runuser -u "$name" -- env HOME="$home" \
          NYX_KEEP_MODELS="${NYX_KEEP_MODELS:-}" \
          NYX_KEEP_PROJECTS="${NYX_KEEP_PROJECTS:-}" \
          bash "$WIPE" || true
      else
        su -s /bin/bash "$name" -c "HOME='$home' NYX_KEEP_MODELS='${NYX_KEEP_MODELS:-}' NYX_KEEP_PROJECTS='${NYX_KEEP_PROJECTS:-}' bash '$WIPE'" || true
      fi
    }

    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
      home="$(getent passwd "$SUDO_USER" | cut -d: -f6 || true)"
      run_wipe "$SUDO_USER" "$home"
    else
      getent passwd | while IFS=: read -r name _ uid _ _ home _; do
        case "$uid" in
          ''|*[!0-9]*) continue ;;
        esac
        [ "$uid" -ge 1000 ] || continue
        [ -d "$home/.config/NyxAgent" ] || [ -d "$home/.config/GrokHub" ] || continue
        run_wipe "$name" "$home"
      done
    fi
    ;;
  remove|upgrade|failed-upgrade|abort-install|abort-upgrade|disappear)
    ;;
  *)
    ;;
esac

exit 0
