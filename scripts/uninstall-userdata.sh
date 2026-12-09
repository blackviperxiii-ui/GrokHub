#!/usr/bin/env bash
# Wipe Nyx Agent user data (conversations, settings, caches, services, keychain).
# Shared by the .deb prerm/postrm (purge), Arch pre_remove, and scripts/uninstall.sh.
#
# Always removes the app's own config/runtime data. User-content folders are
# optional (both on by default):
#   --keep-models / NYX_KEEP_MODELS=1      keep ~/NyxAgent and ~/GrokHub
#   --keep-projects / NYX_KEEP_PROJECTS=1  keep *-Work and Documents trees
#   --delete-models / --delete-projects    force delete (default)
#
# Does not remove a custom files folder the user picked in Settings → Storage.
# Safe to run when nothing is installed; missing paths are ignored.
# Non-interactive package purge/remove follows the defaults (delete both)
# unless NYX_KEEP_MODELS=1 / NYX_KEEP_PROJECTS=1 is set in the environment.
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

DELETE_MODELS=1
DELETE_PROJECTS=1
# Env first (apt remove has no flags); CLI flags below can override.
[[ "${NYX_KEEP_MODELS:-}" == "1" ]] && DELETE_MODELS=0
[[ "${NYX_KEEP_PROJECTS:-}" == "1" ]] && DELETE_PROJECTS=0

usage() {
  sed -n '2,18p' "$0"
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

wipe_models() {
  [[ "$DELETE_MODELS" -eq 1 ]] || return 0
  rm_rf "$HOME_DIR/$INTERNAL_ID"
  rm_rf "$HOME_DIR/$LEGACY_INTERNAL_ID"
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

wipe_keychain_linux() {
  command -v secret-tool >/dev/null 2>&1 || return 0
  local services=("NyxAgent" "GrokHub" "NyxAgent provider keys" "GrokHub provider keys")
  local accounts=(
    shell-console-key shell-xai-oauth xai-oauth imagine-oauth
    hub-join-token hub-join-cert-fingerprint fleet-identity-key
    learned-tier-key home-assistant-token telephony-api-key
    telephony-webhook-secret desktop-portal-restore gw2-api-key
    destiny2-api-key provider-openrouter
  )
  local service account
  for service in "${services[@]}"; do
    for account in "${accounts[@]}"; do
      secret-tool clear service "$service" username "$account" 2>/dev/null || true
      # keyring chunk layout
      secret-tool clear service "$service" username "${account}#n" 2>/dev/null || true
      local i
      for i in $(seq 0 31); do
        secret-tool clear service "$service" username "${account}.${i}" 2>/dev/null || true
      done
    done
  done
}

wipe_keychain_macos() {
  command -v security >/dev/null 2>&1 || return 0
  local services=("NyxAgent" "GrokHub" "NyxAgent provider keys" "GrokHub provider keys")
  local accounts=(
    shell-console-key shell-xai-oauth xai-oauth imagine-oauth
    hub-join-token hub-join-cert-fingerprint fleet-identity-key
    learned-tier-key home-assistant-token telephony-api-key
    telephony-webhook-secret desktop-portal-restore gw2-api-key
    destiny2-api-key provider-openrouter
  )
  local service account
  for service in "${services[@]}"; do
    for account in "${accounts[@]}"; do
      security delete-generic-password -s "$service" -a "$account" 2>/dev/null || true
      security delete-generic-password -s "$service" -a "${account}#n" 2>/dev/null || true
      local i
      for i in $(seq 0 31); do
        security delete-generic-password -s "$service" -a "${account}.${i}" 2>/dev/null || true
      done
    done
  done
}

main() {
  case "$(uname -s)" in
    Darwin)
      stop_macos_agents
      kill_app_processes
      wipe_app_owned
      wipe_models
      wipe_projects
      wipe_macos_support
      wipe_keychain_macos
      ;;
    *)
      stop_linux_units
      kill_app_processes
      wipe_app_owned
      wipe_models
      wipe_projects
      wipe_linux_desktop_entries
      wipe_keychain_linux
      ;;
  esac
}

main
