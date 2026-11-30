# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Windows-safe test patterns (ratchet) ------------------------------------
# Flags new hits in Rust test files of:
#   1) unquoted multi-word `echo ` inside a string (PowerShell prints each
#      bare word on its own line — see #2370),
#   2) a hardcoded `/tmp/` path,
#   3) an assert that hand-joins path parts with `/` via format! or "+ \"/\" +".
# Approved path: grokhub_core::test_support::shell ({echo_line, fail_with, tmp_*}).
# Baseline lists today's hits; only new ones fail. Shrink the baseline when
# you clean a hit up.
BASELINE="scripts/ci-guards.d/baselines/22-test-portability.txt"
if python3 - "$BASELINE" <<'PY'
import pathlib
import re
import subprocess
import sys

baseline_path = pathlib.Path(sys.argv[1])

# All tracked Rust sources (echo hits hide in #[cfg(test)] modules of
# non-*_tests.rs files too). /tmp and hand-joined path checks stay on
# test-named files so production path strings are not ratcheted.
listing = subprocess.run(
    ["git", "ls-files", "-z", "--", "*.rs"],
    check=True,
    stdout=subprocess.PIPE,
).stdout
all_rs = []
test_rs = []
for raw in listing.decode("utf-8", "surrogateescape").split("\0"):
    if not raw:
        continue
    p = raw.replace("\\", "/")
    all_rs.append(p)
    name = p.rsplit("/", 1)[-1]
    if name.endswith("_tests.rs") or name == "tests.rs" or "/tests/" in p:
        test_rs.append(p)

# echo <tok> <tok...> with no leading quote after echo (inside a string).
# Requires at least two bare words after `echo`.
ECHO_UNQUOTED = re.compile(
    r"""(?x)
    echo\s+
    (?!['"`])
    ([A-Za-z0-9_./${}-]+)
    (\s+[A-Za-z0-9_./${}-]+)+
    """
)
TMP = re.compile(r"/tmp/")
# Hand-joined `/` in an assert-ish format! or string concat.
HAND_JOIN = re.compile(
    r"""(?x)
    (?:
        format!\s*\(\s*"(?:[^"]*?\{\}[^"]*?/[^"]*?\{\}|[^"]*?\{\}[^"]*?/\{\})"
      | \+\s*"/"\s*\+
      | \.join\s*\(\s*"/"\s*\)
    )
    """
)
ASSERTISH = re.compile(r"assert(?:_eq|_ne|_matches)?!|\bexpect\b|\bassert!")

def read_lines(path):
    try:
        return pathlib.Path(path).read_text(encoding="utf-8").splitlines()
    except OSError as e:
        print(f"ci-guards: cannot read {path}: {e}", file=sys.stderr)
        sys.exit(2)

hits = []
for path in all_rs:
    for i, line in enumerate(read_lines(path), 1):
        stripped = line.lstrip()
        if stripped.startswith("//"):
            continue
        if ECHO_UNQUOTED.search(line):
            snippet = stripped[:120].replace("\t", " ")
            hits.append(f"{path}:{i}:unquoted-echo:{snippet}")

for path in test_rs:
    for i, line in enumerate(read_lines(path), 1):
        stripped = line.lstrip()
        if stripped.startswith("//"):
            continue
        kinds = []
        if TMP.search(line):
            kinds.append("tmp-path")
        if HAND_JOIN.search(line) and ASSERTISH.search(line):
            kinds.append("hand-joined-path")
        for kind in kinds:
            snippet = stripped[:120].replace("\t", " ")
            hits.append(f"{path}:{i}:{kind}:{snippet}")

hits.sort()
current = set(hits)

if not baseline_path.is_file():
    print(
        f"ci-guards: missing test-portability baseline {baseline_path}",
        file=sys.stderr,
    )
    sys.exit(2)

baseline = set()
for line in baseline_path.read_text(encoding="utf-8").splitlines():
    line = line.strip()
    if not line or line.startswith("#"):
        continue
    baseline.add(line)

new = sorted(current - baseline)
if new:
    print(
        "ci-guards: new Windows-unsafe test patterns "
        f"({len(new)} new / {len(current)} total). "
        "Use grokhub_core::test_support::shell "
        "(echo_line, fail_with, tmp_dir/tmp_path), or raise the baseline "
        f"in {baseline_path} with a reason:",
        file=sys.stderr,
    )
    for h in new:
        print(f"  {h}", file=sys.stderr)
    sys.exit(1)

gone = len(baseline - current)
print(
    f"ci-guards: test-portability ok "
    f"({len(current)} hits, baseline {len(baseline)}"
    + (f", {gone} cleared — shrink the baseline" if gone else "")
    + ")"
)
PY
then
  :
else
  fail=1
fi
unset BASELINE
