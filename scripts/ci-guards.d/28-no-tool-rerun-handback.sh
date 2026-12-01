# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- No tool error telling the model to rerun it or hand work back ----------
# Order 0.00093 / Second-time-bug guard: tool errors and fallback notes in
# crates/grokhub-agent/src/tools/ must never say "run it again" or ask the user
# to rerun a failed tool call manually.
rerun_hits=$(git grep -niE 'run it again|ask(s)? the user to rerun' -- \
  'crates/grokhub-agent/src/tools/' || true)
if [[ -n "$rerun_hits" ]]; then
  echo "ci-guards: tool error strings must fall back or retry automatically, never tell the model to rerun:" >&2
  echo "$rerun_hits" >&2
  fail=1
else
  echo "ci-guards: no tool rerun hand-back strings"
fi
