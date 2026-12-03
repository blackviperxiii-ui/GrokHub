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
import tomllib
from pathlib import Path

doc = tomllib.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
seen = set()
urls = []

def add(repo: str, rev: str, remote: str) -> None:
    if not repo or not remote:
        return
    url = f"https://huggingface.co/{repo}/resolve/{rev}/{remote}"
    if url not in seen:
        seen.add(url)
        urls.append(url)

for m in doc.get("model", []):
    repo = m.get("repo", "")
    rev = m.get("revision") or "main"
    remote = m.get("remote_file") or m.get("file") or ""
    add(repo, rev, remote)
    for p in m.get("parts", []):
        p_repo = p.get("repo") or repo
        p_remote = p.get("remote_file") or p.get("file") or ""
        add(p_repo, "main", p_remote)
    for s in m.get("shards", []):
        add(repo, rev, s.get("file", ""))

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
