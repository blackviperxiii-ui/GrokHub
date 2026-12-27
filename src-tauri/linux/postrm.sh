#!/bin/sh
# Deb postrm: safety-net wipe on purge. The real wipe runs in prerm (remove)
# while /usr/lib/nyx-agent/uninstall-userdata.sh is still on disk. By purge
# time that file is gone, so this embeds a copy of the wipe script.
# Non-interactive purge follows the defaults (delete models + projects).
set -e

case "$1" in
  purge)
    WIPE="$(mktemp)"
    # shellcheck disable=SC2064
    trap 'rm -f "$WIPE"' EXIT INT HUP TERM
    cat >"$WIPE" <<'UNINSTALL_USERDATA_EOF'
#!/usr/bin/env bash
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
[[ "${NYX_KEEP_MODELS:-}" == "1" ]] && DELETE_MODELS=0
[[ "${NYX_KEEP_PROJECTS:-}" == "1" ]] && DELETE_PROJECTS=0
for arg in "$@"; do
  case "$arg" in
    --keep-models) DELETE_MODELS=0 ;;
    --keep-projects) DELETE_PROJECTS=0 ;;
    --delete-models) DELETE_MODELS=1 ;;
    --delete-projects) DELETE_PROJECTS=1 ;;
  esac
done
rm_rf() { local path="$1"; if [[ -e "$path" || -L "$path" ]]; then rm -rf -- "$path"; fi; }
stop_linux_units() {
  command -v systemctl >/dev/null 2>&1 || return 0
  local unit
  for unit in nyx-hub.service nyx-automations.service nyx-fleet.service grokhub.service; do
    systemctl --user disable --now "$unit" 2>/dev/null || true
    rm_rf "$CONFIG_HOME/systemd/user/$unit"
  done
  systemctl --user daemon-reload 2>/dev/null || true
}
kill_app_processes() {
  command -v pkill >/dev/null 2>&1 || return 0
  local bin escaped name
  for bin in "$HOME_DIR/.local/bin/nyx-agent" "$HOME_DIR/.local/bin/nyx-hub" "$HOME_DIR/.local/bin/grokhub" /usr/bin/nyx-agent /usr/bin/nyx-hub /usr/bin/grokhub /usr/lib/nyx-agent/nyx-agent /usr/lib/nyx-agent/nyx-hub; do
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
  for name in "${LEGACY_PRODUCTS[@]}"; do rm_rf "$docs/$name"; done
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
wipe_keychain_linux() {
  command -v secret-tool >/dev/null 2>&1 || return 0
  local services=("NyxAgent" "GrokHub" "NyxAgent provider keys" "GrokHub provider keys")
  local accounts=(shell-console-key shell-xai-oauth xai-oauth imagine-oauth hub-join-token hub-join-cert-fingerprint fleet-identity-key learned-tier-key home-assistant-token telephony-api-key telephony-webhook-secret desktop-portal-restore gw2-api-key destiny2-api-key provider-openrouter)
  local service account i
  for service in "${services[@]}"; do
    for account in "${accounts[@]}"; do
      secret-tool clear service "$service" username "$account" 2>/dev/null || true
      secret-tool clear service "$service" username "${account}#n" 2>/dev/null || true
      for i in $(seq 0 31); do
        secret-tool clear service "$service" username "${account}.${i}" 2>/dev/null || true
      done
    done
  done
}
stop_linux_units
kill_app_processes
wipe_app_owned
wipe_models
wipe_projects
wipe_linux_desktop_entries
wipe_keychain_linux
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
