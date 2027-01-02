#!/usr/bin/env bash
# Tests src-tauri/linux/postrm.sh in throwaway temp directories with stubbed
# getent, runuser, su, and system tools:
#   1) runuser path: generated $WIPE has mode 0444, executes and wipes fake
#      home, and is removed by the EXIT trap.
#   2) su fallback path (no runuser in PATH): generated $WIPE has mode 0444,
#      executes and wipes fake home, and is removed by the EXIT trap.
#   3) upgrade path: leaves fake home untouched.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
POSTRM="$root/src-tauri/linux/postrm.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# Keep the wipe away from this machine's own app and keychain.
export NYX_APP_BIN="" XDG_RUNTIME_DIR="$TMP/no-run"
unset DBUS_SESSION_BUS_ADDRESS NYX_KEEP_MODELS NYX_KEEP_PROJECTS

pass=0
failed=0

ok() {
  pass=$((pass + 1))
  echo "ok: $1"
}

fail_msg() {
  failed=$((failed + 1))
  echo "FAIL: $1" >&2
}

seed_home() {
  local home="$1"
  mkdir -p "$home/.config/NyxAgent" "$home/NyxAgent/models" "$home/NyxAgent-Work/proj"
  printf '{}' > "$home/.config/NyxAgent/shell.json"
  printf 'model' > "$home/NyxAgent/models/m.gguf"
  printf 'notes' > "$home/NyxAgent-Work/proj/a.txt"
}

check_wiped() {
  local label="$1" home="$2"
  if [[ ! -e "$home/.config/NyxAgent/shell.json" && ! -e "$home/NyxAgent/models/m.gguf" && ! -e "$home/NyxAgent-Work/proj/a.txt" ]]; then
    ok "$label: wipe script deleted seeded user data"
  else
    fail_msg "$label: seeded user data remained in $home"
  fi
}

make_common_stubs() {
  local bin="$1" fake_home="$2"
  mkdir -p "$bin"
  for tool in systemctl pkill secret-tool update-desktop-database; do
    cat > "$bin/$tool" <<'EOF'
#!/bin/sh
exit 0
EOF
    chmod +x "$bin/$tool"
  done
  cat > "$bin/getent" <<EOF
#!/bin/sh
printf 'testuser:x:1001:1001::%s:/bin/bash\n' "$fake_home"
EOF
  chmod +x "$bin/getent"
}

# --- Case 1: runuser path ---------------------------------------------------
HOME_RU="$TMP/home-runuser"
BIN_RU="$TMP/bin-runuser"
REC_RU="$TMP/runuser-wipe.path"
MODE_RU="$TMP/runuser-wipe.mode"
seed_home "$HOME_RU"
make_common_stubs "$BIN_RU" "$HOME_RU"

cat > "$BIN_RU/runuser" <<EOF
#!/usr/bin/env bash
set -euo pipefail
# Expected: -u <name> -- env HOME=... ... bash <wipe>
shift 3
wipe="\${@: -1}"
printf '%s' "\$wipe" > "$REC_RU"
stat -c '%a' "\$wipe" > "$MODE_RU"
env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME -u XDG_DOCUMENTS_DIR "\$@"
EOF
chmod +x "$BIN_RU/runuser"

if env -u SUDO_USER -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME -u XDG_DOCUMENTS_DIR \
  PATH="$BIN_RU:$PATH" sh "$POSTRM" purge; then
  ok "runuser path: postrm.sh purge exited 0"
else
  fail_msg "runuser path: postrm.sh purge failed"
fi

if [[ -f "$MODE_RU" && "$(cat "$MODE_RU")" == "444" ]]; then
  ok "runuser path: generated wipe script mode is 0444"
else
  fail_msg "runuser path: expected wipe script mode 444, got '$(cat "$MODE_RU" 2>/dev/null || echo missing)'"
fi

check_wiped "runuser path" "$HOME_RU"

if [[ -f "$REC_RU" && ! -e "$(cat "$REC_RU")" ]]; then
  ok "runuser path: EXIT trap removed temp wipe script"
else
  fail_msg "runuser path: temp wipe script was not removed"
fi

# --- Case 2: su fallback path (no runuser in PATH) --------------------------
HOME_SU="$TMP/home-su"
BIN_SU="$TMP/bin-su"
REC_SU="$TMP/su-wipe.path"
MODE_SU="$TMP/su-wipe.mode"
seed_home "$HOME_SU"
make_common_stubs "$BIN_SU" "$HOME_SU"

for tool in mktemp cat chmod rm rmdir cut bash env stat seq sed tr dirname; do
  if tool_path="$(command -v "$tool" 2>/dev/null)"; then
    ln -sf "$tool_path" "$BIN_SU/$tool"
  fi
done

cat > "$BIN_SU/su" <<EOF
#!/usr/bin/env bash
set -euo pipefail
# Expected: -s /bin/bash <name> -c "<cmd>"
cmd="\$5"
if [[ "\$cmd" =~ bash\ \'([^\']+)\' ]]; then
  wipe="\${BASH_REMATCH[1]}"
else
  echo "stub su: could not find wipe path in: \$cmd" >&2
  exit 1
fi
printf '%s' "\$wipe" > "$REC_SU"
stat -c '%a' "\$wipe" > "$MODE_SU"
env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME -u XDG_DOCUMENTS_DIR bash -c "\$cmd"
EOF
chmod +x "$BIN_SU/su"

if env -u SUDO_USER -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME -u XDG_DOCUMENTS_DIR \
  PATH="$BIN_SU" /bin/sh "$POSTRM" purge; then
  ok "su path: postrm.sh purge exited 0"
else
  fail_msg "su path: postrm.sh purge failed"
fi

if [[ -f "$MODE_SU" && "$(cat "$MODE_SU")" == "444" ]]; then
  ok "su path: generated wipe script mode is 0444"
else
  fail_msg "su path: expected wipe script mode 444, got '$(cat "$MODE_SU" 2>/dev/null || echo missing)'"
fi

check_wiped "su path" "$HOME_SU"

if [[ -f "$REC_SU" && ! -e "$(cat "$REC_SU")" ]]; then
  ok "su path: EXIT trap removed temp wipe script"
else
  fail_msg "su path: temp wipe script was not removed"
fi

# --- Case 3: upgrade path leaves user data untouched ------------------------
HOME_UP="$TMP/home-upgrade"
seed_home "$HOME_UP"
if HOME="$HOME_UP" XDG_CONFIG_HOME="$HOME_UP/.config" sh "$POSTRM" upgrade; then
  if [[ -f "$HOME_UP/.config/NyxAgent/shell.json" && -f "$HOME_UP/NyxAgent/models/m.gguf" && -f "$HOME_UP/NyxAgent-Work/proj/a.txt" ]]; then
    ok "upgrade path: preserved seeded user data"
  else
    fail_msg "upgrade path: deleted user data"
  fi
else
  fail_msg "upgrade path: postrm.sh upgrade failed"
fi

echo "passed=$pass failed=$failed"
(( failed == 0 ))
