# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- 5. ci-gate waits on every job and fails when the changes job fails --------
# ci-gate is the required check, and GitHub counts a skipped job as passed. A
# gate that only tests `needs.changes.outputs.*` is skipped when `changes`
# fails or times out, so the pull request could merge with nothing built. The
# gate must run whenever the run was not cancelled (a job-level if: with
# `!cancelled()` and no `needs.changes.outputs`), fail in a step of its own when
# `changes` did not succeed, and list in `needs:` every job in ci.yml except
# the ones that run after it (they name ci-gate in their own `needs:`).
gate_yml=.github/workflows/ci.yml
if [[ ! -f "$gate_yml" ]]; then
  echo "ci-guards: missing $gate_yml" >&2
  fail=1
else
  gate_bad=$(awk '
    function needs_of(line,    s) {
      s = line
      sub(/^[[:space:]]*needs:[[:space:]]*/, "", s)
      gsub(/[][[:space:]]/, "", s)
      return "," s ","
    }
    /^[^[:space:]#]/ { job = ""; in_jobs = ($0 ~ /^jobs:/); next }
    in_jobs && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ {
      job = $1; sub(/:$/, "", job)
      order[++jobs] = job
      next
    }
    job == "" { next }
    /^    needs:/ { needs[job] = needs_of($0); next }
    job == "ci-gate" && /^    if:/ {
      gate_if = 1
      if (!index($0, "!cancelled()")) gate_if_bad = gate_if_bad "the job-level if: needs !cancelled()\n"
      if (index($0, "needs.changes.outputs")) gate_if_bad = gate_if_bad "the job-level if: must not test needs.changes.outputs\n"
      next
    }
    job == "ci-gate" {
      if (step_if == NR - 1 && $0 ~ /^[[:space:]]+run: exit 1[[:space:]]*$/) fail_step = 1
      if ($0 ~ /^[[:space:]]+(- )?if: needs\.changes\.result != \047success\047[[:space:]]*$/) step_if = NR
    }
    END {
      if (!("ci-gate" in needs)) { print "ci-gate: job not found, or it has no needs:"; exit }
      if (!gate_if) print "ci-gate: needs a job-level if: with !cancelled()"
      printf "%s", gate_if_bad
      if (!fail_step) print "ci-gate: needs a step with if: needs.changes.result != \047success\047 and run: exit 1"
      if (!index(needs["ci-gate"], ",changes,")) print "ci-gate: needs: must list changes"
      for (i = 1; i <= jobs; i++) {
        j = order[i]
        if (j == "ci-gate" || index(needs[j], ",ci-gate,")) continue
        if (!index(needs["ci-gate"], "," j ",")) print "ci-gate: needs: does not list " j
      }
    }
  ' "$gate_yml")
  if [[ -n "$gate_bad" ]]; then
    echo "ci-guards: $gate_yml lets the required check pass without the jobs it stands for:" >&2
    echo "$gate_bad" >&2
    fail=1
  else
    echo "ci-guards: ci-gate waits on every ci.yml job and fails when the changes job fails"
  fi
fi
