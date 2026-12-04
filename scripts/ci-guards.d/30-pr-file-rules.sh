# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# --- Shared PR helpers (labels + version fingerprints) -------------------------
pr_labels_csv=""
pr_merge_base=""
pr_changed=()

fetch_pr_labels() {
  # Prefer live PR labels (API/gh). The pull_request event payload is a
  # snapshot: a workflow re-run after adding a label still sees the old
  # labels unless we refetch. labeled/unlabeled triggers also re-run CI.
  pr_labels_csv="${GITHUB_PR_LABELS:-}"
  if [[ -n "$pr_labels_csv" ]]; then
    return
  fi
  local pr_number=""
  if [[ -n "${GITHUB_EVENT_PATH:-}" && -f "${GITHUB_EVENT_PATH}" ]]; then
    pr_number=$(python3 -c 'import json,os; e=json.load(open(os.environ["GITHUB_EVENT_PATH"])); print(e.get("pull_request",{}).get("number") or e.get("number") or "")')
  fi
  if [[ -n "$pr_number" && -n "${GITHUB_REPOSITORY:-}" ]]; then
    if command -v gh >/dev/null 2>&1; then
      pr_labels_csv=$(GH_TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}" gh api "repos/${GITHUB_REPOSITORY}/pulls/${pr_number}" --jq '[.labels[].name]|join(",")' 2>/dev/null || true)
    elif [[ -n "${GITHUB_TOKEN:-}" ]]; then
      pr_labels_csv=$(
        PR_NUMBER="$pr_number" python3 <<'PY' 2>/dev/null || true
import json, os, urllib.request
req = urllib.request.Request(
    f"https://api.github.com/repos/{os.environ['GITHUB_REPOSITORY']}/pulls/{os.environ['PR_NUMBER']}",
    headers={
        "Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}",
        "Accept": "application/vnd.github+json",
        "User-Agent": "ci-guards",
    },
)
print(",".join(l["name"] for l in json.load(urllib.request.urlopen(req)).get("labels", [])))
PY
      )
    fi
  fi
  if [[ -z "$pr_labels_csv" && -n "${GITHUB_EVENT_PATH:-}" && -f "${GITHUB_EVENT_PATH}" ]]; then
    pr_labels_csv=$(python3 -c 'import json,os; e=json.load(open(os.environ["GITHUB_EVENT_PATH"])); print(",".join(l["name"] for l in e.get("pull_request",{}).get("labels",[])))')
  fi
}

workspace_package_version() {
  local file="$1"
  [[ -f "$file" ]] || { echo ""; return; }
  python3 - "$file" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
try:
    pkg = text.split("[workspace.package]", 1)[1].split("[workspace.dependencies]", 1)[0]
except IndexError:
    print("")
    raise SystemExit(0)
for line in pkg.splitlines():
    s = line.strip()
    if s.startswith("version") and "=" in s:
        print(s.split("=", 1)[1].strip().strip('"'))
        break
else:
    print("")
PY
}

# A PKGBUILD's pkgver line (`cargo xtask bump` rewrites it). The rest of the
# recipe (depends, build, package) is ordinary packaging.
pkgbuild_version_line() {
  local file="$1"
  [[ -f "$file" ]] || { echo ""; return; }
  grep -E '^pkgver=' "$file" | head -n1 || true
}

grokhub_lock_versions() {
  local file="$1"
  [[ -f "$file" ]] || { echo ""; return; }
  python3 - "$file" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read().splitlines()
want = {
    "grokhub-agent",
    "grokhub-code",
    "grokhub-core",
    "grokhub-desktop",
    "grokhub-hub",
    "grokhub-proto",
}
out = []
i = 0
while i < len(text):
    line = text[i]
    if line.startswith("name = \"") and line[8:-1] in want:
        ver = ""
        if i + 1 < len(text) and text[i + 1].startswith("version = \""):
            ver = text[i + 1][11:-1]
        out.append(ver)
    i += 1
# Distinct versions only: a new workspace crate at the current version is
# not a version change, while a bump of any grokhub-* entry still is.
print(",".join(sorted(set(out))))
PY
}

reference_version_fingerprint() {
  local file="$1" version="$2"
  [[ -f "$file" ]] || { echo ""; return; }
  python3 - "$file" "$version" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
v = sys.argv[2]
needles = [
    f"**v{v}**",
]
print("|".join(f"{n}:{text.count(n)}" for n in needles))
PY
}

# --- 3 + 5. PR-only rules (Cargo.lock hatch + non-release version files) -------
if [[ "${GITHUB_EVENT_NAME:-}" == "pull_request" ]]; then
  base_ref="${GITHUB_BASE_REF:-beta}"
  # Full history for merge-base (no shallow --depth that can miss the fork point).
  git fetch --no-tags origin "$base_ref" >/dev/null 2>&1 || true
  pr_merge_base=$(git merge-base "origin/${base_ref}" HEAD 2>/dev/null || true)
  if [[ -z "$pr_merge_base" ]]; then
    echo "ci-guards: could not resolve merge-base against origin/${base_ref}; failing PR file rules" >&2
    fail=1
  else
    # Capture first: mapfile < <(...) would swallow a git diff failure and
    # leave an empty file list that skips every PR rule.
    if ! changed_out=$(git diff --name-only "$pr_merge_base"...HEAD); then
      echo "ci-guards: git diff against merge-base failed; failing PR file rules" >&2
      fail=1
      changed_out=""
    fi
    mapfile -t pr_changed <<<"$changed_out"
    [[ -n "$changed_out" ]] || pr_changed=()
    fetch_pr_labels
    echo "ci-guards: PR labels=[${pr_labels_csv}]"

    # --- 3. Cargo.lock needs dependencies label --------------------------------
    # Each lockfile (Cargo.lock, src-tauri/Cargo.lock) is checked on its own.
    # Its Cargo.toml files are the ones in its folder that no deeper lockfile
    # owns, and only a change that still shows once the TOML is parsed
    # (comments and package versions aside) counts as a dependency edit.
    lock_dirs=()
    if ! lock_list=$(git ls-files -- 'Cargo.lock' '*/Cargo.lock'); then
      echo "ci-guards: git ls-files for the lockfiles failed; failing PR file rules" >&2
      fail=1
      lock_list=""
    fi
    while IFS= read -r l; do
      [[ -n "$l" ]] && lock_dirs+=("$(dirname "$l")")
    done <<<"$lock_list"
    lock_owner() {
      local path="$1" d best=""
      for d in "${lock_dirs[@]+"${lock_dirs[@]}"}"; do
        if [[ "$d" == . || "$path" == "$d/"* ]] && ((${#d} > ${#best})); then
          best="$d"
        fi
      done
      printf '%s\n' "${best:-.}"
    }
    locks_changed=()
    for f in "${pr_changed[@]+"${pr_changed[@]}"}"; do
      case "$f" in
        Cargo.lock|*/Cargo.lock) locks_changed+=("$f") ;;
      esac
    done
    if ((${#locks_changed[@]} == 0)); then
      echo "ci-guards: Cargo.lock unchanged"
    fi
    for lock in "${locks_changed[@]+"${locks_changed[@]}"}"; do
      lock_dir=$(dirname "$lock")
      toml_paths=()
      for f in "${pr_changed[@]+"${pr_changed[@]}"}"; do
        case "$f" in
          Cargo.toml|*/Cargo.toml)
            [[ "$(lock_owner "$f")" == "$lock_dir" ]] && toml_paths+=("$f")
            ;;
        esac
      done
      toml_dep=0
      for t in "${toml_paths[@]+"${toml_paths[@]}"}"; do
        old_toml=$(mktemp)
        git show "$pr_merge_base:$t" >"$old_toml" 2>/dev/null || true
        if python3 - "$old_toml" "$t" <<'PY'
import sys, tomllib

def load(path):
    try:
        with open(path, "rb") as f:
            data = tomllib.load(f)
    except FileNotFoundError:
        return {}
    for table in (data.get("package"), data.get("workspace", {}).get("package")):
        if isinstance(table, dict):
            table.pop("version", None)
    return data

# Exit 0 only for a real change; an unreadable file is not a dependency edit.
try:
    sys.exit(0 if load(sys.argv[1]) != load(sys.argv[2]) else 1)
except Exception:
    sys.exit(1)
PY
        then
          toml_dep=1
        fi
        rm -f "$old_toml"
      done
      # `release` only unlocks a lockfile when grokhub-* package versions
      # changed (xtask bump). Other lock churn still needs `dependencies` or a
      # toml dep edit.
      has_lock_hatch=0
      case ",${pr_labels_csv}," in
        *,dependencies,*|*,deps,*) has_lock_hatch=1 ;;
      esac
      case ",${pr_labels_csv}," in
        *,release,*)
          old_lock=$(mktemp)
          git show "$pr_merge_base:$lock" >"$old_lock" 2>/dev/null || true
          old_gv=$(grokhub_lock_versions "$old_lock")
          new_gv=$(grokhub_lock_versions "$lock")
          rm -f "$old_lock"
          if [[ -n "$old_gv" && -n "$new_gv" && "$old_gv" != "$new_gv" ]]; then
            has_lock_hatch=1
          fi
          ;;
      esac
      if (( toml_dep == 0 && has_lock_hatch == 0 )); then
        echo "ci-guards: $lock changed without a Cargo.toml dependency edit beside it or the 'dependencies'/'release' (grokhub-* versions) label." >&2
        echo "ci-guards: add label 'dependencies' for a lock-only dep bump, 'release' for xtask bump of grokhub-* versions, or include the Cargo.toml dep change." >&2
        fail=1
      else
        echo "ci-guards: $lock change allowed (toml_dep=$toml_dep hatch=$has_lock_hatch)"
      fi
    done

    # --- 5. Non-release PRs may not touch version lockstep files ---------------
    # Escape hatch: label `release` (promotion / hotfix that runs xtask bump).
    has_release_label=0
    case ",${pr_labels_csv}," in
      *,release,*) has_release_label=1 ;;
    esac

    version_hits=()
    for f in "${pr_changed[@]+"${pr_changed[@]}"}"; do
      case "$f" in
        VERSION|CHANGELOG.md)
          version_hits+=("$f")
          ;;
      esac
    done

    if printf '%s\n' "${pr_changed[@]+"${pr_changed[@]}"}" | grep -qx 'Cargo.toml'; then
      old_toml=$(mktemp)
      git show "$pr_merge_base:Cargo.toml" >"$old_toml" 2>/dev/null || true
      old_ver=$(workspace_package_version "$old_toml")
      new_ver=$(workspace_package_version "Cargo.toml")
      rm -f "$old_toml"
      if [[ -z "$old_ver" || -z "$new_ver" ]]; then
        echo "ci-guards: could not parse Cargo.toml [workspace.package].version (old='${old_ver}' new='${new_ver}')" >&2
        fail=1
      elif [[ "$old_ver" != "$new_ver" ]]; then
        version_hits+=("Cargo.toml[workspace.package].version (${old_ver}->${new_ver})")
      fi
    fi

    for pkgbuild in packaging/PKGBUILD packaging/aur/PKGBUILD; do
      printf '%s\n' "${pr_changed[@]+"${pr_changed[@]}"}" | grep -qx "$pkgbuild" || continue
      old_pkg=$(mktemp)
      git show "$pr_merge_base:$pkgbuild" >"$old_pkg" 2>/dev/null || true
      old_line=$(pkgbuild_version_line "$old_pkg")
      new_line=$(pkgbuild_version_line "$pkgbuild")
      rm -f "$old_pkg"
      if [[ -z "$new_line" ]]; then
        echo "ci-guards: could not find the pkgver line in $pkgbuild" >&2
        fail=1
      elif [[ "$old_line" != "$new_line" ]]; then
        version_hits+=("$pkgbuild (pkgver)")
      fi
    done

    if printf '%s\n' "${pr_changed[@]+"${pr_changed[@]}"}" | grep -qx 'Cargo.lock'; then
      old_lock=$(mktemp)
      git show "$pr_merge_base:Cargo.lock" >"$old_lock" 2>/dev/null || true
      old_gv=$(grokhub_lock_versions "$old_lock")
      new_gv=$(grokhub_lock_versions "Cargo.lock")
      rm -f "$old_lock"
      if [[ -z "$old_gv" || -z "$new_gv" ]]; then
        echo "ci-guards: could not read grokhub-* versions from Cargo.lock (old/new)" >&2
        fail=1
      elif [[ "$old_gv" != "$new_gv" ]]; then
        version_hits+=("Cargo.lock (grokhub-* version)")
      fi
    fi

    if printf '%s\n' "${pr_changed[@]+"${pr_changed[@]}"}" | grep -qx 'docs/REFERENCE.md'; then
      ver_now=$(tr -d '[:space:]' <VERSION)
      old_ref=$(mktemp)
      git show "$pr_merge_base:docs/REFERENCE.md" >"$old_ref" 2>/dev/null || true
      ver_old=$(git show "$pr_merge_base:VERSION" 2>/dev/null | tr -d '[:space:]' || true)
      fp_old_a=$(reference_version_fingerprint "$old_ref" "${ver_old:-$ver_now}")
      fp_new_a=$(reference_version_fingerprint "docs/REFERENCE.md" "${ver_old:-$ver_now}")
      fp_old_b=$(reference_version_fingerprint "$old_ref" "$ver_now")
      fp_new_b=$(reference_version_fingerprint "docs/REFERENCE.md" "$ver_now")
      rm -f "$old_ref"
      if [[ "$fp_old_a" != "$fp_new_a" || "$fp_old_b" != "$fp_new_b" ]]; then
        version_hits+=("docs/REFERENCE.md (version tokens)")
      fi
    fi

    if ((${#version_hits[@]} > 0)); then
      if (( has_release_label == 1 )); then
        echo "ci-guards: version-file edits allowed (release label): ${version_hits[*]}"
      else
        echo "ci-guards: non-release PR touches version lockstep files:" >&2
        for h in "${version_hits[@]}"; do
          echo "  - $h" >&2
        done
        echo "ci-guards: add label 'release' for a promotion/hotfix (cargo xtask bump), or move notes to changelog.d/." >&2
        fail=1
      fi
    else
      echo "ci-guards: no version lockstep file edits"
    fi
  fi
else
  echo "ci-guards: skip PR file rules (event=${GITHUB_EVENT_NAME:-local})"
fi
