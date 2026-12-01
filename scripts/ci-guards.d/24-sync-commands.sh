# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Sync Tauri commands ratchet --------------------------------------------
# Non-async #[tauri::command] handlers run on the Tauri main thread. New sync
# commands fail CI unless converted to `async fn` + `off_main()` or explicitly
# listed in the allowlist with a one-line `# reason`.
ALLOWLIST="scripts/ci-guards.d/baselines/24-sync-commands.txt"
if python3 - "$ALLOWLIST" <<'PY'
import pathlib
import re
import subprocess
import sys

allowlist_path = pathlib.Path(sys.argv[1])
if not allowlist_path.is_file():
    print(f"ci-guards: missing sync commands allowlist {allowlist_path}", file=sys.stderr)
    sys.exit(2)

allowed = {}
bad_entries = []
for lineno, raw in enumerate(allowlist_path.read_text(encoding="utf-8").splitlines(), 1):
    line = raw.strip()
    if not line or line.startswith("#"):
        continue
    if "#" not in line:
        bad_entries.append(f"{allowlist_path}:{lineno}: missing `# reason`: {line}")
        continue
    key, reason = line.split("#", 1)
    key = key.strip()
    reason = reason.strip()
    if not key or ":" not in key or not reason:
        bad_entries.append(f"{allowlist_path}:{lineno}: invalid entry `{line}` (want `<path>:<fn_name> # <reason>`)")
        continue
    allowed[key] = reason

if bad_entries:
    print("ci-guards: invalid sync command allowlist entries:", file=sys.stderr)
    for b in bad_entries:
        print(f"  {b}", file=sys.stderr)
    sys.exit(1)

listing = subprocess.run(
    ["git", "ls-files", "-z", "--", "src-tauri/src"],
    check=True,
    stdout=subprocess.PIPE,
).stdout

sync_cmds = []
for raw in listing.decode("utf-8", "surrogateescape").split("\0"):
    if not raw or not raw.endswith(".rs"):
        continue
    p = raw.replace("\\", "/")
    try:
        lines = pathlib.Path(p).read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError as e:
        print(f"ci-guards: cannot read {p}: {e}", file=sys.stderr)
        sys.exit(2)
    for i, line in enumerate(lines):
        if re.match(r"\s*#\[tauri::command(?:\(.*\))?\]", line):
            for j in range(i + 1, min(i + 10, len(lines))):
                m = re.match(r"\s*(?:pub(?:\([^)]*\))?\s+)?(async\s+)?fn\s+([A-Za-z0-9_]+)", lines[j])
                if m:
                    if not m.group(1):
                        sync_cmds.append(f"{p}:{m.group(2)}")
                    break

unlisted = sorted(set(sync_cmds) - set(allowed))
if unlisted:
    print(
        f"ci-guards: {len(unlisted)} unlisted sync #[tauri::command] handler(s). "
        f"Convert to `async fn` + `off_main()` or add to {allowlist_path} with `# <reason>`:",
        file=sys.stderr,
    )
    for item in unlisted:
        print(f"  {item}", file=sys.stderr)
    sys.exit(1)

gone = len(set(allowed) - set(sync_cmds))
print(
    f"ci-guards: sync-commands ok ({len(sync_cmds)} sync, allowlist {len(allowed)}"
    + (f", {gone} converted/removed" if gone else "")
    + ")"
)
PY
then
  :
else
  fail=1
fi
unset ALLOWLIST
