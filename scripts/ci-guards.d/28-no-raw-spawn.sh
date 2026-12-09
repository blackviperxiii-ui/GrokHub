# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Raw Command::new spawns in production Rust sources ----------------------
# Fails if any non-test Rust source under src-tauri/src or crates/*/src uses a
# raw `Command::new(` directly instead of `nyx_core::proc_util::command(`.
# Allowed exceptions:
# - crates/nyx-core/src/proc_util.rs (defines `proc_util::command`)
# - crates/nyx-hub/src/bin/grokhub.rs (interactive CLI binary wrapper)
# - crates/nyx-agent/src/bin/fake_mcp.rs (test helper binary)
PY_BIN="${PYTHON:-$(command -v python3 || command -v python || true)}"
if [[ -z "$PY_BIN" ]]; then
  echo "ci-guards: python3/python is required for 28-no-raw-spawn.sh" >&2
  fail=1
elif "$PY_BIN" - <<'PY'
import pathlib
import re
import subprocess
import sys

ALLOW = {
    "crates/nyx-core/src/proc_util.rs",
    "crates/nyx-hub/src/bin/grokhub.rs",
    "crates/nyx-agent/src/bin/fake_mcp.rs",
}

listing = subprocess.run(
    [
        "git",
        "ls-files",
        "-z",
        "--",
        "src-tauri/src",
        "crates/nyx-core/src",
        "crates/nyx-agent/src",
        "crates/nyx-code/src",
        "crates/nyx-desktop/src",
        "crates/nyx-hub/src",
    ],
    check=True,
    stdout=subprocess.PIPE,
).stdout

RAW_CMD = re.compile(r"\bCommand::new\s*\(")
violations = []

def non_test_code_lines(text: str):
    in_block = False
    in_str = False
    raw_hashes = None
    in_test_item = False
    saw_brace = False
    depth = 0
    for idx, line in enumerate(text.splitlines(), 1):
        s = line.strip()
        if (
            not in_block
            and not in_str
            and raw_hashes is None
            and not in_test_item
            and (s.startswith("#[cfg(test)]") or s.startswith("#[cfg(all(test,"))
        ):
            in_test_item = True
            saw_brace = False
            depth = 0
            i = line.find("]") + 1
        else:
            i = 0
        was_in_test = in_test_item
        code = []
        n = len(line)
        while i < n:
            if raw_hashes is not None:
                if line[i] == '"' and line[i + 1 : i + 1 + raw_hashes] == "#" * raw_hashes:
                    i += 1 + raw_hashes
                    raw_hashes = None
                else:
                    i += 1
                continue
            if in_block:
                if line[i : i + 2] == "*/":
                    in_block = False
                    i += 2
                else:
                    i += 1
                continue
            if in_str:
                if line[i] == "\\":
                    i += 2
                elif line[i] == '"':
                    in_str = False
                    i += 1
                else:
                    i += 1
                continue
            if line[i : i + 2] == "//":
                break
            if line[i : i + 2] == "/*":
                in_block = True
                i += 2
                continue
            if line[i] == "r" and (i == 0 or not (line[i - 1].isalnum() or line[i - 1] == "_")):
                j = i + 1
                while j < n and line[j] == "#":
                    j += 1
                if j < n and line[j] == '"':
                    raw_hashes = j - (i + 1)
                    i = j + 1
                    continue
            if line[i] == '"':
                in_str = True
                i += 1
                continue
            if line[i] == "'":
                if i + 3 < n and line[i + 1] == "\\":
                    end = line.find("'", i + 2)
                    if end != -1 and end - (i + 2) <= 4:
                        i = end + 1
                        continue
                elif i + 2 < n and line[i + 2] == "'":
                    i += 3
                    continue
            ch = line[i]
            code.append(ch)
            if in_test_item:
                if ch == "{":
                    saw_brace = True
                    depth += 1
                elif ch == "}":
                    depth -= 1
                elif ch == ";" and not saw_brace:
                    in_test_item = False
                if saw_brace and depth <= 0:
                    in_test_item = False
            i += 1
        if not was_in_test:
            cleaned = "".join(code).strip()
            if cleaned:
                yield idx, s, cleaned

for raw in listing.decode("utf-8", "surrogateescape").split("\0"):
    if not raw:
        continue
    p = raw.replace("\\", "/")
    if not p.endswith(".rs") or p in ALLOW:
        continue
    name = p.rsplit("/", 1)[-1]
    if name.endswith("_tests.rs") or name == "tests.rs" or "/tests/" in p or p.endswith("_test.rs"):
        continue
    text = pathlib.Path(p).read_text(encoding="utf-8")
    for idx, s, cleaned in non_test_code_lines(text):
        if RAW_CMD.search(cleaned):
            violations.append(f"{p}:{idx}: {s}")

if violations:
    print(
        f"ci-guards: {len(violations)} raw Command::new() call(s) in production code "
        "(use nyx_core::proc_util::command):",
        file=sys.stderr,
    )
    for v in violations:
        print(f"  {v}", file=sys.stderr)
    sys.exit(1)

print("ci-guards: 28-no-raw-spawn clean (0 raw Command::new calls)")
PY
then
  :
else
  fail=1
fi
