# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- 7d. release.yml checkouts keep the job token out of .git/config ------------
# release.yml runs build scripts and the signing steps. A checkout that
# persists credentials leaves the job token in .git/config for all of them, so
# every actions/checkout step there must set `persist-credentials: false`.
credyml=.github/workflows/release.yml
if [[ ! -f "$credyml" ]]; then
  echo "ci-guards: missing $credyml" >&2
  fail=1
else
  cred_bad=$(awk '
    function finish() {
      if (checkout && !safe) printf "line %d: this actions/checkout step does not set persist-credentials: false\n", start
      checkout = 0; safe = 0
    }
    /^      - / { finish(); start = NR }
    /uses:[[:space:]]*actions\/checkout@/ { checkout = 1 }
    /^[[:space:]]+persist-credentials:[[:space:]]*false[[:space:]]*$/ { safe = 1 }
    END { finish() }
  ' "$credyml")
  if [[ -n "$cred_bad" ]]; then
    echo "ci-guards: $credyml checkouts must set persist-credentials: false:" >&2
    echo "$cred_bad" >&2
    fail=1
  else
    echo "ci-guards: every checkout in $credyml sets persist-credentials: false"
  fi
fi
