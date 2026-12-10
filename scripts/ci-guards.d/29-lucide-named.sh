# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- lucide-react: named imports only (Order 0.148) ----------------------------
# No star, default, deep-path import or string lookup, so the bundler can drop
# the icons the UI does not use. ui/src/lucideLint.test.ts holds the bad forms
# as test strings, so it is left out.
lucide_paths=('ui/src/*.ts' 'ui/src/*.tsx' 'ui/src/**/*.ts' 'ui/src/**/*.tsx' ':!ui/src/lucideLint.test.ts')
lucide_hits="$(
  git grep -nE \
    -e "import[[:space:]]*\*[[:space:]]+as[[:space:]]+[A-Za-z0-9_]+[[:space:]]+from[[:space:]]+['\"]lucide-react['\"]" \
    -e "import[[:space:]]+[A-Za-z0-9_]+[[:space:]]+from[[:space:]]+['\"]lucide-react['\"]" \
    -e "from[[:space:]]+['\"]lucide-react/[^'\"]+['\"]" \
    -- "${lucide_paths[@]}" || true
)"
lucide_dyn="$(
  git grep -nE -e 'from[[:space:]]+['\''"]lucide-react['\''"]' -- "${lucide_paths[@]}" \
    | while IFS= read -r line; do
        file="${line%%:*}"
        # Same file: Icons[ / icons[ / Lucide[ lookup after a lucide import.
        if git grep -nE '\b(Icons|icons|Lucide|lucide)(Icons)?[[:space:]]*\[' -- "$file" >/dev/null 2>&1; then
          printf '%s\n' "$line (dynamic lookup in file)"
        fi
      done || true
)"
if [[ -n "${lucide_hits}${lucide_dyn}" ]]; then
  echo "ci-guards: lucide-react must use named imports only (no star, default, deep path, or string lookup):" >&2
  [[ -n "$lucide_hits" ]] && printf '%s\n' "$lucide_hits" >&2
  [[ -n "$lucide_dyn" ]] && printf '%s\n' "$lucide_dyn" >&2
  fail=1
else
  echo "ci-guards: lucide-react imports are all named"
fi
unset lucide_paths lucide_hits lucide_dyn
