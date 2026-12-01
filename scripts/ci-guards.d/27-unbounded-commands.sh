# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Unbounded child-process commands (ratchet) ------------------------------
# Fails on any NEW bare `.output()` or `.status()` on a std::process::Command in
# non-test Rust sources under src-tauri/src and crates/*/src outside the
# baseline. Use grokhub_core::proc_util::output_within (or bounded helper)
# so a stuck OS tool cannot wedge a thread or hold locks forever.
BASELINE="scripts/ci-guards.d/baselines/27-unbounded-commands.txt"
PY_BIN="${PYTHON:-$(command -v python3 || command -v python || true)}"
if [[ -z "$PY_BIN" ]]; then
  echo "ci-guards: python3/python is required for 27-unbounded-commands.sh" >&2
  fail=1
elif "$PY_BIN" - "$BASELINE" <<'PY'
import pathlib
import re
import subprocess
import sys

baseline_path = pathlib.Path(sys.argv[1])
if not baseline_path.is_file():
    print(f"ci-guards: missing unbounded-commands baseline {baseline_path}", file=sys.stderr)
    sys.exit(2)

listing = subprocess.run(
    [
        "git",
        "ls-files",
        "-z",
        "--",
        "src-tauri/src",
        "crates/grokhub-core/src",
        "crates/grokhub-agent/src",
        "crates/grokhub-desktop/src",
    ],
    check=True,
    stdout=subprocess.PIPE,
).stdout

OUTPUT_RE = re.compile(r"\.output\(\)")
STATUS_RE = re.compile(r"\.status\(\)")
CMD_HINT_RE = re.compile(
    r"Command::new\b|\bCommand\b|\.creation_flags\b|\.args?\(|\b(?:cmd|child)\s*\.\s*status\(\)"
)

hits = []
for raw in listing.decode("utf-8", "surrogateescape").split("\0"):
    if not raw:
        continue
    p = raw.replace("\\", "/")
    if not p.endswith(".rs"):
        continue
    name = p.rsplit("/", 1)[-1]
    if name.endswith("_tests.rs") or name == "tests.rs" or "/tests/" in p or p.endswith("_test.rs"):
        continue
    lines = pathlib.Path(p).read_text(encoding="utf-8").splitlines()
    in_test_mod = False
    for idx, line in enumerate(lines, 1):
        s = line.strip()
        if s == "#[cfg(test)]":
            in_test_mod = True
        if in_test_mod or s.startswith("//"):
            continue
        matched = False
        if OUTPUT_RE.search(line):
            matched = True
        elif STATUS_RE.search(line):
            ctx = "\n".join(lines[max(0, idx - 8) : idx])
            if CMD_HINT_RE.search(ctx):
                matched = True
        if matched:
            snippet = s[:120].replace("\t", " ")
            hits.append(f"{p}:{idx}:unbounded-command:{snippet}")

current = set(hits)
baseline = set()
for line in baseline_path.read_text(encoding="utf-8").splitlines():
    line = line.strip()
    if not line or line.startswith("#"):
        continue
    baseline.add(line)

new = sorted(current - baseline)
if new:
    print(
        f"ci-guards: new unbounded std::process::Command .output()/.status() calls ({len(new)} new / {len(current)} total). "
        "Use grokhub_core::proc_util::output_within instead:",
        file=sys.stderr,
    )
    for h in new:
        print(f"  {h}", file=sys.stderr)
    sys.exit(1)

gone = len(baseline - current)
print(
    f"ci-guards: unbounded-commands ok ({len(current)} hits, baseline {len(baseline)}"
    + (f", {gone} cleared — shrink the baseline" if gone else "")
    + ")"
)
PY
then
  :
else
  fail=1
fi
unset BASELINE PY_BIN
