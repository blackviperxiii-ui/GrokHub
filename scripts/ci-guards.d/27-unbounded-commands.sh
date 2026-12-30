# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Unbounded child-process commands (ratchet) ------------------------------
# Fails on any NEW bare `.output()` or `.status()` on a std::process::Command in
# non-test Rust sources under src-tauri/src and crates/*/src outside the
# baseline (path:kind:snippet, no line numbers; repeats are counted). Use nyx_core::proc_util::output_within (or bounded helper)
# so a stuck OS tool cannot wedge a thread or hold locks forever.
BASELINE="scripts/ci-guards.d/baselines/27-unbounded-commands.txt"
PY_BIN="${PYTHON:-$(command -v python3 || command -v python || true)}"
if [[ -z "$PY_BIN" ]]; then
  echo "ci-guards: python3/python is required for 27-unbounded-commands.sh" >&2
  fail=1
elif "$PY_BIN" - "$BASELINE" <<'PY'
import collections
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
        "crates/nyx-core/src",
        "crates/nyx-agent/src",
        "crates/nyx-desktop/src",
    ],
    check=True,
    stdout=subprocess.PIPE,
).stdout

# An indexed `.output()[..]` is a byte buffer, never a child process.
OUTPUT_RE = re.compile(r"\.output\(\)(?!\[)")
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
            hits.append((f"{p}:unbounded-command:{snippet}", idx))

current = collections.Counter(key for key, _ in hits)
line_numbers = collections.defaultdict(list)
for key, lineno in hits:
    line_numbers[key].append(lineno)
baseline = collections.Counter()
for line in baseline_path.read_text(encoding="utf-8").splitlines():
    line = line.strip()
    if not line or line.startswith("#"):
        continue
    baseline[line] += 1

new = sorted((current - baseline).items())
if new:
    print(
        f"ci-guards: new unbounded std::process::Command .output()/.status() calls ({sum(n for _, n in new)} new / {sum(current.values())} total). "
        "Use nyx_core::proc_util::output_within instead:",
        file=sys.stderr,
    )
    for key, extra in new:
        where = ",".join(str(n) for n in line_numbers[key])
        print(f"  {key} (+{extra}; lines {where})", file=sys.stderr)
    sys.exit(1)

cleared = baseline - current
for key in sorted(cleared):
    print(f"  cleared: {key}", file=sys.stderr)
gone = sum(cleared.values())
print(
    f"ci-guards: unbounded-commands ok ({sum(current.values())} hits, baseline {sum(baseline.values())}"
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
