#!/usr/bin/env bash
# Wipe Nyx Agent user data (conversations, settings, caches, services, keychain).
# Shared by the .deb postrm (purge), Arch post_remove, and scripts/uninstall.sh.
#
# Does not remove a custom files folder the user picked in Settings → Storage
# (only the default Documents/"Nyx Agent" tree and the home work/models trees).
# Safe to run when nothing is installed; missing paths are ignored.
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
  local label plist
  for label in "${BUNDLE_ID}.automations" "${BUNDLE_ID}.fleet"; do
    launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
    launchctl unload "$HOME_DIR/Library/LaunchAgents/${label}.plist" 2>/dev/null || true
    rm_rf "$HOME_DIR/Library/LaunchAgents/${label}.plist"
  done
}

kill_app_processes() {
  # Best-effort: ignore failures when nothing is running.
  if command -v pkill >/dev/null 2>&1; then
    pkill -f '(^|/)(nyx-agent|nyx-hub|grokhub-shell|grokhub-hub|Loadout|grokhub)( |$)' 2>/dev/null || true
  fi
}

wipe_config_and_runtime() {
  rm_rf "$CONFIG_HOME/$INTERNAL_ID"
  rm_rf "$CONFIG_HOME/$LEGACY_INTERNAL_ID"
  rm_rf "$CONFIG_HOME/${LEGACY_INTERNAL_ID}.pre-nyx-backup"
  rm_rf "$DATA_HOME/$BUNDLE_ID"
  rm_rf "$DATA_HOME/$LEGACY_BUNDLE_ID"
  rm_rf "$CACHE_HOME/$BUNDLE_ID"
  rm_rf "$CACHE_HOME/$LEGACY_BUNDLE_ID"
  rm_rf "$STATE_HOME/$BUNDLE_ID"
  rm_rf "$STATE_HOME/$LEGACY_BUNDLE_ID"

  # Default user-content trees (not a custom files_root).
  rm_rf "$HOME_DIR/${INTERNAL_ID}-Work"
  rm_rf "$HOME_DIR/${LEGACY_INTERNAL_ID}-Work"
  rm_rf "$HOME_DIR/$INTERNAL_ID"
  rm_rf "$HOME_DIR/$LEGACY_INTERNAL_ID"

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
      wipe_config_and_runtime
      wipe_macos_support
      wipe_keychain_macos
      ;;
    *)
      stop_linux_units
      kill_app_processes
      wipe_config_and_runtime
      wipe_linux_desktop_entries
      wipe_keychain_linux
      ;;
  esac
}

main "$@"
