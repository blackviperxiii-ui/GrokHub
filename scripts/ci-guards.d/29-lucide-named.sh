#!/usr/bin/env bash
# lucide-react: named imports only (Order 0.148). No star, default, or string lookup.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
hits="$(
  git -C "$root" grep -nE \
    -e "import[[:space:]]*\*[[:space:]]+as[[:space:]]+[A-Za-z0-9_]+[[:space:]]+from[[:space:]]+['\"]lucide-react['\"]" \
    -e "import[[:space:]]+[A-Za-z0-9_]+[[:space:]]+from[[:space:]]+['\"]lucide-react['\"]" \
    -e "from[[:space:]]+['\"]lucide-react/[^'\"]+['\"]" \
    -- 'ui/src/*.ts' 'ui/src/*.tsx' 'ui/src/**/*.ts' 'ui/src/**/*.tsx' \
    || true
)"

dyn="$(
  git -C "$root" grep -nE \
    -e 'from[[:space:]]+['\''"]lucide-react['\''"]' \
    -- 'ui/src/*.ts' 'ui/src/*.tsx' 'ui/src/**/*.ts' 'ui/src/**/*.tsx' \
    | while IFS= read -r line; do
        file="${line%%:*}"
        # Same file: Icons[ / icons[ / Lucide[ lookup after a lucide import.
        if git -C "$root" grep -nE '\b(Icons|icons|Lucide|lucide)(Icons)?[[:space:]]*\[' -- "$file" >/dev/null 2>&1; then
          printf '%s\n' "$line (dynamic lookup in file)"
        fi
      done || true
)"

if [[ -n "${hits}${dyn}" ]]; then
  echo "lucide-react must use named imports only (no star, default, deep path, or string lookup):" >&2
  [[ -n "$hits" ]] && printf '%s\n' "$hits" >&2
  [[ -n "$dyn" ]] && printf '%s\n' "$dyn" >&2
  exit 1
fi
