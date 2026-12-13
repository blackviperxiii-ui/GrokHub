# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Feature folder and lib.rs command ratchets ----------------------------
# Keeps flat ui/src/ and monolithic src-tauri/src/lib.rs from growing:
#   1) No new top-level files directly under ui/src/ (use ui/src/features/<name>/).
#   2) No new #[tauri::command] definitions in src-tauri/src/lib.rs beyond
#      LIB_RS_COMMANDS_MAX (put new backend modules in src-tauri/src/<name>/).
UI_BASELINE="scripts/ci-guards.d/baselines/26-feature-folders-ui.txt"
LIB_MAX="${LIB_RS_COMMANDS_MAX:-129}"
if python3 - "$UI_BASELINE" "$LIB_MAX" <<'PY'
import pathlib
import re
import subprocess
import sys

baseline_path = pathlib.Path(sys.argv[1])
lib_max = int(sys.argv[2])
if not baseline_path.is_file():
    print(f"ci-guards: missing UI baseline {baseline_path}", file=sys.stderr)
    sys.exit(2)

baseline = set()
for raw in baseline_path.read_text(encoding="utf-8").splitlines():
    line = raw.strip()
    if not line or line.startswith("#"):
        continue
    baseline.add(line)

listing = subprocess.run(
    ["git", "ls-files", "-z", "--", "ui/src"],
    check=True,
    stdout=subprocess.PIPE,
).stdout

top_ui = []
for raw in listing.decode("utf-8", "surrogateescape").split("\0"):
    if not raw:
        continue
    p = raw.replace("\\", "/")
    if p.startswith("ui/src/") and "/" not in p[len("ui/src/"):]:
        top_ui.append(p)

unlisted_ui = sorted(set(top_ui) - baseline)
if unlisted_ui:
    print(
        f"ci-guards: {len(unlisted_ui)} new top-level file(s) in ui/src/. "
        "Put new UI features under ui/src/features/<name>/ (component, api, tests, styles together):",
        file=sys.stderr,
    )
    for p in unlisted_ui:
        print(f"  {p}", file=sys.stderr)
    sys.exit(1)

lib_rs = pathlib.Path("src-tauri/src/lib.rs")
lib_cmds = 0
if lib_rs.is_file():
    lib_text = lib_rs.read_text(encoding="utf-8", errors="replace")
    lib_cmds = len(re.findall(r"^\s*#\[tauri::command(?:\(.*\))?\]", lib_text, re.M))

if lib_cmds > lib_max:
    print(
        f"ci-guards: src-tauri/src/lib.rs has {lib_cmds} #[tauri::command] definitions "
        f"(ratchet max {lib_max}). Place new commands in src-tauri/src/<name>/ modules "
        "and only register them in lib.rs.",
        file=sys.stderr,
    )
    sys.exit(1)

gone_ui = len(baseline - set(top_ui))
print(
    f"ci-guards: feature-folders ok (ui/src top-level {len(top_ui)}/{len(baseline)}"
    + (f", {gone_ui} migrated" if gone_ui else "")
    + f"; lib.rs commands {lib_cmds}/{lib_max})"
)
PY
then
  :
else
  fail=1
fi
unset UI_BASELINE LIB_MAX
