#!/bin/sh
# Deb postrm: wipe user data only on purge (not on upgrade or plain remove).
# Invoked as root by dpkg; wipe each logged-in user's home via getent.
set -e

case "$1" in
  purge)
    SCRIPT_DIR="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
    # Bundled next to this script at build time when referenced from conf;
    # fall back to the repo layout when developers run it by hand.
    USERDATA=""
    for candidate in \
      "$SCRIPT_DIR/uninstall-userdata.sh" \
      "$SCRIPT_DIR/../../scripts/uninstall-userdata.sh" \
      "/usr/lib/nyx-agent/uninstall-userdata.sh"
    do
      if [ -f "$candidate" ]; then
        USERDATA="$candidate"
        break
      fi
    done

    if [ -z "$USERDATA" ]; then
      echo "nyx-agent postrm: uninstall-userdata.sh missing; skipping user wipe" >&2
      exit 0
    fi

    # Wipe the invoking user's data when SUDO_USER is set, else every login
    # shell home that still has a NyxAgent or GrokHub config folder.
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
      home="$(getent passwd "$SUDO_USER" | cut -d: -f6 || true)"
      if [ -n "$home" ] && [ -d "$home" ]; then
        runuser -u "$SUDO_USER" -- env HOME="$home" bash "$USERDATA" || \
          su -s /bin/bash "$SUDO_USER" -c "HOME='$home' bash '$USERDATA'" || true
      fi
    else
      getent passwd | while IFS=: read -r name _ uid _ _ home _; do
        case "$uid" in
          ''|*[!0-9]*) continue ;;
        esac
        [ "$uid" -ge 1000 ] || continue
        [ -d "$home/.config/NyxAgent" ] || [ -d "$home/.config/GrokHub" ] || continue
        runuser -u "$name" -- env HOME="$home" bash "$USERDATA" 2>/dev/null || \
          su -s /bin/bash "$name" -c "HOME='$home' bash '$USERDATA'" 2>/dev/null || true
      done
    fi
    ;;
  remove|upgrade|failed-upgrade|abort-install|abort-upgrade|disappear)
    ;;
  *)
    ;;
esac

exit 0
