#!/usr/bin/env bash
# HEAD every local_catalog.toml resolve URL (main file + parts). Fail on
# HTTP 401/403/404 so a gated or removed Hugging Face file can't ship unnoticed.
# Uses remote_file when set (same as model_download::resolve_url / remote_name).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CATALOG="${1:-$ROOT/crates/grokhub-core/data/local_catalog.toml}"

if [[ ! -f "$CATALOG" ]]; then
  echo "catalog-hf-head: missing $CATALOG" >&2
  exit 1
fi

mapfile -t urls < <(python3 - "$CATALOG" <<'PY'
import sys
from pathlib import Path

text = Path(sys.argv[1]).read_text()
seen = set()
urls = []

def add(repo: str, remote: str) -> None:
    if not repo or not remote:
        return
    url = f"https://huggingface.co/{repo}/resolve/main/{remote}"
    if url not in seen:
        seen.add(url)
        urls.append(url)

model_repo = None
model_file = None
model_remote = None
in_part = False
part_repo = None
part_file = None
part_remote = None

def flush_model() -> None:
    global model_repo, model_file, model_remote
    remote = model_remote or model_file
    add(model_repo, remote)
    model_repo = model_file = model_remote = None

def flush_part() -> None:
    global in_part, part_repo, part_file, part_remote
    if not in_part:
        return
    remote = part_remote or part_file
    add(part_repo or model_repo, remote)
    in_part = False
    part_repo = part_file = part_remote = None

for raw in text.splitlines():
    line = raw.strip()
    if line.startswith("[[model]]"):
        flush_part()
        flush_model()
        continue
    if line.startswith("[[model.parts]]"):
        flush_part()
        in_part = True
        part_repo = part_file = part_remote = None
        continue
    if "=" not in line or line.startswith("#"):
        continue
    key, _, val = line.partition("=")
    key = key.strip()
    val = val.strip().strip('"')
    if in_part:
        if key == "repo":
            part_repo = val
        elif key == "file":
            part_file = val
        elif key == "remote_file":
            part_remote = val
    else:
        if key == "repo":
            model_repo = val
        elif key == "file":
            model_file = val
        elif key == "remote_file":
            model_remote = val

flush_part()
flush_model()
for u in urls:
    print(u)
PY
)

if ((${#urls[@]} == 0)); then
  echo "catalog-hf-head: no resolve URLs in $CATALOG" >&2
  exit 1
fi

fail=0
ok=0
unsure=0
tmpdir=$(mktemp -d)
trap 'rm -rf "$tmpdir"' EXIT

i=0
for url in "${urls[@]}"; do
  (
    code=$(curl -sS -o /dev/null -w "%{http_code}" \
      --connect-timeout 10 --max-time 30 \
      -L --max-redirs 5 -I "$url" 2>"$tmpdir/$i.err") || code=000
    echo "$code $url" >"$tmpdir/$i.out"
  ) &
  i=$((i + 1))
  if (( i % 8 == 0 )); then
    wait
  fi
done
wait

shopt -s nullglob
for out in "$tmpdir"/*.out; do
  # URL may contain spaces? no — read first field then rest
  code=$(awk '{print $1}' "$out")
  url=$(awk '{print substr($0, index($0,$2))}' "$out")
  case "$code" in
    200|206|302|307|308)
      ok=$((ok + 1))
      ;;
    401|403|404)
      echo "catalog-hf-head: FAIL HTTP $code  $url" >&2
      fail=1
      ;;
    000)
      err=${out%.out}.err
      echo "catalog-hf-head: warn network  $url ($(tr '\n' ' ' <"$err" 2>/dev/null))" >&2
      unsure=$((unsure + 1))
      ;;
    *)
      echo "catalog-hf-head: warn HTTP $code  $url" >&2
      unsure=$((unsure + 1))
      ;;
  esac
done

if (( fail != 0 )); then
  echo "catalog-hf-head: failed (${ok} ok of ${#urls[@]})" >&2
  exit 1
fi
echo "catalog-hf-head: ok (${ok} of ${#urls[@]} URLs; ${unsure} could not be checked)"
