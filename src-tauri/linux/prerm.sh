#!/bin/sh
# Deb prerm: wipe user data on remove while package files still exist.
# Skip on upgrade so an apt upgrade never deletes conversations/settings.
set -e

case "$1" in
  remove)
    USERDATA="/usr/lib/nyx-agent/uninstall-userdata.sh"
    if [ ! -f "$USERDATA" ]; then
      echo "nyx-agent prerm: uninstall-userdata.sh missing; skipping user wipe" >&2
      exit 0
    fi

    run_wipe() {
      name="$1"
      home="$2"
      if [ -z "$home" ] || [ ! -d "$home" ]; then
        return 0
      fi
      # Forward keep env so apt remove can keep models/projects without flags.
      if command -v runuser >/dev/null 2>&1; then
        runuser -u "$name" -- env HOME="$home" \
          NYX_KEEP_MODELS="${NYX_KEEP_MODELS:-}" \
          NYX_KEEP_PROJECTS="${NYX_KEEP_PROJECTS:-}" \
          bash "$USERDATA" || true
      else
        su -s /bin/bash "$name" -c "HOME='$home' NYX_KEEP_MODELS='${NYX_KEEP_MODELS:-}' NYX_KEEP_PROJECTS='${NYX_KEEP_PROJECTS:-}' bash '$USERDATA'" || true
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
  upgrade|deconfigure|failed-upgrade)
    ;;
  *)
    ;;
esac

exit 0
