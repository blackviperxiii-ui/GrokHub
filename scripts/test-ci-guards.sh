#!/usr/bin/env bash
# Fail-closed regression tests for scripts/ci-guards.sh and scripts/ci-guards.d/.
# Builds a throwaway origin + clone, runs the guard script in PR mode against
# crafted bad inputs, and asserts it exits non-zero (never skip-passes).
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
REAL_GIT="$(command -v git)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export REAL_GIT

# Stub cargo (xtask bump --check always ok) and a git shim that can fail one
# subcommand (FAIL_GIT_SUBCMD) or one exact command line (FAIL_GIT_ARGS).
mkdir -p "$TMP/shim"
printf '#!/usr/bin/env bash\nexit 0\n' >"$TMP/shim/cargo"
printf '#!/usr/bin/env bash\nif [[ "${1:-}" == "${FAIL_GIT_SUBCMD:-}" ]]; then exit 2; fi\nif [[ -n "${FAIL_GIT_ARGS:-}" && "$*" == "$FAIL_GIT_ARGS" ]]; then exit 2; fi\nexec "$REAL_GIT" "$@"\n' >"$TMP/shim/git"
chmod +x "$TMP/shim/cargo" "$TMP/shim/git"

"$REAL_GIT" init -q --bare -b beta "$TMP/origin.git"
"$REAL_GIT" clone -q "$TMP/origin.git" "$TMP/work" 2>/dev/null
W="$TMP/work"
mkdir -p "$W/scripts" "$W/crates/nyx-core/src/slash"
cp "$SRC/scripts/ci-guards.sh" "$W/scripts/ci-guards.sh"
cp -r "$SRC/scripts/ci-guards.d" "$W/scripts/ci-guards.d"
cp "$SRC/scripts/aur-srcinfo.py" "$W/scripts/aur-srcinfo.py"
printf 'fn main() {}\n' >"$W/crates/nyx-core/src/slash/mod.rs"
printf '[workspace.package]\nversion = "1.0.0"\n\n[workspace.dependencies]\n' >"$W/Cargo.toml"
printf 'name = "nyx-core"\nversion = "1.0.0"\n' >"$W/Cargo.lock"
printf '1.0.0\n' >"$W/VERSION"
mkdir -p "$W/packaging/aur"
printf 'pkgname=grokhub\npkgver=1.0.0\npkgdesc="Old"\n' >"$W/packaging/PKGBUILD"
# Full enough for scripts/aur-srcinfo.py --check (ci-guards 42-aur-srcinfo).
cat >"$W/packaging/aur/PKGBUILD" <<'PKG'
pkgname=grokhub
pkgver=1.0.0
pkgrel=1
pkgdesc="Old"
arch=('x86_64')
url="https://example.com/GrokHub"
license=('MIT')
depends=('gtk3')
optdepends=('ffmpeg: Imagine video')
makedepends=('cargo' 'git')
options=('!debug')
install=grokhub.install
source=("${pkgname}::git+https://example.com/GrokHub.git#tag=v${pkgver}")
sha256sums=('SKIP')
PKG
python3 "$W/scripts/aur-srcinfo.py" --write
mkdir -p "$W/.github/workflows"
SHA=0123456789abcdef0123456789abcdef01234567
# Job `a` stays last: the pinned-action cases append steps to it.
cat >"$W/.github/workflows/ci.yml" <<YAML
jobs:
  changes:
    outputs:
      code: \${{ github.event_name != 'pull_request' || steps.filter.outputs.code == 'true' || steps.paths.outputs.embedded == 'true' }}
      rust: \${{ github.event_name != 'pull_request' || steps.filter.outputs.rust == 'true' || steps.paths.outputs.embedded == 'true' }}
    steps:
      - id: paths
        with:
          filters: |
            embedded:
              - 'crates/**/*.md'
              - 'src-tauri/**/*.md'
              - 'PRIVACY.md'
              - 'docs/compass/**'
              - 'docs/eval/**'
  rust-lint:
    needs: changes
    if: needs.changes.outputs.rust == 'true'
  ui:
    needs: changes
    if: needs.changes.outputs.ui == 'true'
  ci-gate:
    needs: [changes, rust-lint, ui, a]
    if: \${{ !cancelled() }}
    steps:
      - name: changes job must succeed
        if: needs.changes.result != 'success'
        run: exit 1
  auto-merge:
    needs: ci-gate
  a:
    steps:
      - uses: actions/checkout@$SHA # v4
      - uses: ./.github/actions/local
YAML
cat >"$W/.github/workflows/release.yml" <<'YAML'
jobs:
  plan:
    steps:
      - name: Plan
        id: plan
        run: |
          echo "sha=$(git rev-parse HEAD)" >> "$GITHUB_OUTPUT"
          if [ "$GITHUB_REF_TYPE" = tag ]; then
            # Before any build or signing: the tag must be this commit's VERSION.
            bash scripts/release-tag-check.sh "$GITHUB_REF_NAME" || exit 1
            echo "build=true" >> "$GITHUB_OUTPUT"; exit 0
          fi
          echo "build=true" >> "$GITHUB_OUTPUT"
YAML
"$REAL_GIT" -C "$W" add -A
"$REAL_GIT" -C "$W" commit -q -m base
"$REAL_GIT" -C "$W" push -q origin HEAD:beta

pass=0
failed=0

# run_guard <expect: pass|fail> <name> [FAIL_GIT_SUBCMD]
run_guard() {
  local expect="$1" name="$2" shim="${3:-}" rc=0
  PATH="$TMP/shim:$PATH" FAIL_GIT_SUBCMD="$shim" FAIL_GIT_ARGS="${FAIL_GIT_ARGS:-}" GITHUB_EVENT_NAME=pull_request \
    GITHUB_BASE_REF=beta GITHUB_PR_LABELS="${LABELS:-none}" LIB_RS_COMMANDS_MAX="${LIB_RS_COMMANDS_MAX:-129}" \
    bash "$W/scripts/ci-guards.sh" >"$TMP/out.log" 2>&1 || rc=$?
  if { [[ "$expect" == pass && $rc -eq 0 ]] || [[ "$expect" == fail && $rc -ne 0 ]]; }; then
    echo "ok   $name"
    pass=$((pass + 1))
  else
    echo "FAIL $name (expected $expect, rc=$rc)"
    sed 's/^/    | /' "$TMP/out.log"
    failed=$((failed + 1))
  fi
}

# fresh_pr: reset the PR branch to origin/beta; caller mutates, then commit_pr.
fresh_pr() {
  "$REAL_GIT" -C "$W" checkout -q -B pr origin/beta
  LABELS=none
}
commit_pr() {
  "$REAL_GIT" -C "$W" add -A
  "$REAL_GIT" -C "$W" commit -q --allow-empty -m change
}

fresh_pr
printf '// harmless\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard pass "baseline harmless PR passes"

# ---- 22-test-portability: unquoted multi-word echo vs quoted --------------
# The fixture copies the real baseline; only *new* hits fail the ratchet.
fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf '#[test]\nfn bad() {\n    let _ = "echo 2 tests failed";\n}\n' \
  >"$W/crates/nyx-core/src/port_tests.rs"
commit_pr
run_guard fail "unquoted multi-word echo in a test file fails"

fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf '#[test]\nfn ok() {\n    let _ = "echo '\''2 tests failed'\''";\n}\n' \
  >"$W/crates/nyx-core/src/port_tests.rs"
commit_pr
run_guard pass "quoted multi-word echo in a test file passes"

fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf '#[test]\nfn ok_prose() {\n    let _ = "never echo checklist wording";\n}\n' \
  >"$W/crates/nyx-core/src/port_tests.rs"
commit_pr
run_guard pass "English prose 'never echo ...' in a test file passes"

fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf '#[test]\nfn bad_and() {\n    let _ = "true && echo 2 tests failed";\n}\n' \
  >"$W/crates/nyx-core/src/port_tests.rs"
commit_pr
run_guard fail "unquoted multi-word echo after && in a test file fails"

fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf '#[test]\nfn bad_semi() {\n    let _ = "true; echo 2 tests failed";\n}\n' \
  >"$W/crates/nyx-core/src/port_tests.rs"
commit_pr
run_guard fail "unquoted multi-word echo after ; in a test file fails"

# ---- 22/27 baselines hold no line numbers: a shifted hit is not a new hit ---
# The real baseline is empty, so each case adds the one hit it needs.
baseline_one_output() {
  printf 'crates/nyx-agent/src/elevate.rs:unbounded-command:.output();\n' \
    >>"$W/scripts/ci-guards.d/baselines/27-unbounded-commands.txt"
}
fresh_pr
baseline_one_output
mkdir -p "$W/crates/nyx-agent/src"
printf '// a\n// b\nfn one() {\n    let _ = proc_util::command("x")\n        .output();\n}\n' \
  >"$W/crates/nyx-agent/src/elevate.rs"
commit_pr
run_guard pass "a baselined unbounded-command hit at a new line number passes"

fresh_pr
mkdir -p "$W/crates/nyx-agent/src"
printf 'fn one() {\n    let _ = Command::new("x")\n        .output();\n}\n' \
  >"$W/crates/nyx-agent/src/elevate.rs"
commit_pr
run_guard fail "an unbounded command outside the baseline fails"

fresh_pr
mkdir -p "$W/crates/nyx-core/src"
printf 'fn one(b: &B) -> &[u8] {\n    &b.output()[..2]\n}\n' \
  >"$W/crates/nyx-core/src/buffer.rs"
commit_pr
run_guard pass "a byte buffer named output is not a child process"

fresh_pr
baseline_one_output
mkdir -p "$W/crates/nyx-agent/src"
printf 'fn one() {\n    let _ = Command::new("x")\n        .output();\n}\nfn two() {\n    let _ = Command::new("y")\n        .output();\n}\n' \
  >"$W/crates/nyx-agent/src/elevate.rs"
commit_pr
run_guard fail "a repeat of a baselined unbounded-command snippet beyond its count fails"

# ---- 24-sync-commands: unlisted sync command fails, reasoned/async pass --
fresh_pr
mkdir -p "$W/src-tauri/src"
printf '#[tauri::command]\nfn new_sync() {}\n' >"$W/src-tauri/src/cmd.rs"
commit_pr
run_guard fail "unlisted sync tauri command fails"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf '#[tauri::command]\nfn bad_entry() {}\n' >"$W/src-tauri/src/cmd.rs"
printf 'src-tauri/src/cmd.rs:bad_entry\n' >>"$W/scripts/ci-guards.d/baselines/24-sync-commands.txt"
commit_pr
run_guard fail "allowlisted sync tauri command without reason fails"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf '#[tauri::command]\nfn listed_sync() {}\n' >"$W/src-tauri/src/cmd.rs"
printf 'src-tauri/src/cmd.rs:listed_sync # in-memory: test\n' >>"$W/scripts/ci-guards.d/baselines/24-sync-commands.txt"
commit_pr
run_guard pass "allowlisted sync tauri command with reason passes"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf '#[tauri::command]\nasync fn ok_async() {}\n' >"$W/src-tauri/src/cmd.rs"
commit_pr
run_guard pass "new async tauri command passes without allowlist"

# ---- 26-feature-folders: new flat ui/src or lib.rs commands fail; feature folders pass --
fresh_pr
mkdir -p "$W/ui/src"
printf 'export const x = 1;\n' >"$W/ui/src/NewWidget.tsx"
commit_pr
run_guard fail "new top-level file in ui/src fails"

fresh_pr
mkdir -p "$W/ui/src/features/widget"
printf 'export const x = 1;\n' >"$W/ui/src/features/widget/Widget.tsx"
commit_pr
run_guard pass "new file under ui/src/features/ passes"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf '#[tauri::command]\nasync fn extra() {}\n' >"$W/src-tauri/src/lib.rs"
commit_pr
LIB_RS_COMMANDS_MAX=0 run_guard fail "new tauri command in lib.rs above ratchet fails"

fresh_pr
mkdir -p "$W/src-tauri/src/widget"
printf '#[tauri::command]\nasync fn ok_mod() {}\n' >"$W/src-tauri/src/widget/mod.rs"
commit_pr
LIB_RS_COMMANDS_MAX=0 run_guard pass "new tauri command in feature module passes"

run_guard fail "git grep error fails" grep
run_guard fail "git diff error fails" diff
# Only the case-clash guard runs exactly `git ls-files -z`.
FAIL_GIT_ARGS="ls-files -z" run_guard fail "git ls-files -z error fails"

fresh_pr
printf '<<<<<<< HEAD\n' >>"$W/VERSION.txt"
commit_pr
run_guard fail "conflict marker fails"

fresh_pr
printf 'a\n' >"$W/Notes.md"
printf 'b\n' >"$W/notes.md"
commit_pr
run_guard fail "two paths that differ only by case fail"

fresh_pr
mkdir -p "$W/docs/Guide" "$W/docs/guide"
printf 'a\n' >"$W/docs/Guide/a.md"
printf 'b\n' >"$W/docs/guide/b.md"
commit_pr
run_guard fail "two folders that differ only by case fail"

fresh_pr
mkdir -p "$W/ui/src"
printf 'export {};\n' >"$W/ui/src/ChatFind.tsx"
printf 'export {};\n' >"$W/ui/src/chatFind.ts"
commit_pr
run_guard fail "JS/TS modules that differ only by case fail"

fresh_pr
mkdir -p "$W/ui/src/games"
printf 'export {};\n' >"$W/ui/src/Games.tsx"
printf 'export {};\n' >"$W/ui/src/games/index.tsx"
commit_pr
run_guard fail "a module and a folder index that differ only by case fail"

fresh_pr
mkdir -p "$W/ui/src"
printf 'export {};\n' >"$W/ui/src/Foo.mts"
printf 'export {};\n' >"$W/ui/src/foo.d.mts"
commit_pr
run_guard fail "a .mts module and a .d.mts that differ only by case fail"

fresh_pr
mkdir -p "$W/docs/guide"
printf 'a\n' >"$W/docs/Guide"
printf 'b\n' >"$W/docs/guide/a.md"
commit_pr
run_guard fail "a file and a folder that differ only by case fail"

fresh_pr
mkdir -p "$W/docs"
printf 'a\n' >"$W/docs/Été.md"
printf 'b\n' >"$W/docs/été.md"
commit_pr
run_guard fail "non-ASCII names that differ only by case fail"

fresh_pr
mkdir -p "$W/docs"
printf 'a\n' >"$W/docs/ς.md"
printf 'b\n' >"$W/docs/σ.md"
commit_pr
run_guard fail "final sigma and sigma, one name on Windows, fail"

fresh_pr
mkdir -p "$W/ui/src/features/case_test/Panel" "$W/ui/src/features/case_test/games"
for f in ChatFindBar.tsx chatFind.ts chatFind.test.ts types.d.ts types.ts Panel.tsx Panel/index.tsx Games.tsx games/Wow.tsx straße.ts strasse.ts; do
  printf 'export {};\n' >"$W/ui/src/features/case_test/$f"
done
commit_pr
run_guard pass "distinct module names, a .d.ts beside its module, a same-case folder index, a folder without one, and ß beside ss pass"

fresh_pr
printf '[workspace]\nversion = "1.0.1"\n' >"$W/Cargo.toml"
commit_pr
run_guard fail "unparseable Cargo.toml version fails"

fresh_pr
sed -i 's/"Old"/"New"/' "$W/packaging/PKGBUILD"
commit_pr
run_guard pass "clone PKGBUILD recipe edit without a pkgver change passes"

fresh_pr
sed -i 's/pkgdesc="Old"/pkgdesc="New"/' "$W/packaging/aur/PKGBUILD"
commit_pr
run_guard fail "AUR PKGBUILD edit without refreshing .SRCINFO fails"

fresh_pr
sed -i 's/pkgdesc="Old"/pkgdesc="New"/' "$W/packaging/aur/PKGBUILD"
python3 "$W/scripts/aur-srcinfo.py" --write
commit_pr
run_guard pass "AUR PKGBUILD recipe edit with matching .SRCINFO passes"

fresh_pr
sed -i 's/^pkgver=1.0.0$/pkgver=1.0.1/' "$W/packaging/PKGBUILD"
commit_pr
run_guard fail "PKGBUILD pkgver bump without release fails"
LABELS=release run_guard pass "PKGBUILD pkgver bump with release passes"

fresh_pr
sed -i 's/^pkgver=1.0.0$/pkgver=1.0.1/' "$W/packaging/aur/PKGBUILD"
commit_pr
run_guard fail "AUR PKGBUILD pkgver bump without release fails"

fresh_pr
printf '1.0.1\n' >"$W/VERSION"
commit_pr
run_guard fail "VERSION edit without release fails"
LABELS=release run_guard pass "VERSION edit with release passes"

fresh_pr
printf '# Changelog\n\n- Edited by hand.\n' >"$W/CHANGELOG.md"
commit_pr
run_guard fail "CHANGELOG.md edit without release fails"
LABELS=release run_guard pass "CHANGELOG.md edit with release passes"

fresh_pr
sed -i '/^pkgver=/d' "$W/packaging/aur/PKGBUILD"
commit_pr
run_guard fail "PKGBUILD missing its pkgver line fails"
LABELS=release run_guard fail "PKGBUILD missing its pkgver line fails even with release"

fresh_pr
printf 'name = "other"\nversion = "1.0.0"\n' >"$W/Cargo.lock"
commit_pr
LABELS=dependencies run_guard fail "Cargo.lock without grokhub versions fails"

fresh_pr
printf 'name = "nyx-core"\nversion = "1.0.0"\n\nname = "nyx-proto"\nversion = "1.0.0"\n' >"$W/Cargo.lock"
commit_pr
LABELS=dependencies run_guard pass "new grokhub crate at the current version passes"

fresh_pr
printf 'name = "nyx-core"\nversion = "1.0.1"\n' >"$W/Cargo.lock"
commit_pr
LABELS=dependencies run_guard fail "grokhub-* lock version bump without release fails"

fresh_pr
printf '\nname = "serde"\nversion = "1.0.0"\n' >>"$W/Cargo.lock"
printf '# a note\n' >>"$W/Cargo.toml"
commit_pr
run_guard fail "Cargo.lock churn beside a comment-only Cargo.toml edit fails"

fresh_pr
printf '\nname = "serde"\nversion = "1.0.0"\n' >>"$W/Cargo.lock"
printf 'serde = "1"\n' >>"$W/Cargo.toml"
commit_pr
run_guard pass "Cargo.lock churn beside a Cargo.toml dependency edit passes"

fresh_pr
mkdir -p "$W/src-tauri"
printf 'name = "nyx-shell"\nversion = "1.0.0"\n\nname = "serde"\nversion = "1.0.0"\n' >"$W/src-tauri/Cargo.lock"
commit_pr
run_guard fail "src-tauri/Cargo.lock churn with no label fails"
LABELS=dependencies run_guard pass "src-tauri/Cargo.lock churn with the dependencies label passes"

fresh_pr
mkdir -p "$W/src-tauri"
printf 'name = "nyx-shell"\nversion = "1.0.0"\n\nname = "serde"\nversion = "1.0.0"\n' >"$W/src-tauri/Cargo.lock"
printf 'serde = "1"\n' >>"$W/Cargo.toml"
commit_pr
run_guard fail "src-tauri/Cargo.lock churn beside a dependency edit in the root Cargo.toml fails"

fresh_pr
mkdir -p "$W/src-tauri"
printf 'name = "nyx-shell"\nversion = "1.0.0"\n\nname = "serde"\nversion = "1.0.0"\n' >"$W/src-tauri/Cargo.lock"
printf '[package]\nname = "nyx-shell"\nversion = "1.0.0"\n\n[dependencies]\nserde = "1"\n' >"$W/src-tauri/Cargo.toml"
commit_pr
run_guard pass "src-tauri/Cargo.lock churn beside a src-tauri/Cargo.toml dependency edit passes"

fresh_pr
printf '      - uses: actions/cache@v4\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "workflow action pinned to a tag fails"

fresh_pr
printf '      - uses: attacker/action@main # uses: ./local\n      - uses: attacker/action@v1 # uses: actions/checkout@%s\n' "$SHA" \
  >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "a trailing comment can't make an unpinned action look pinned"

fresh_pr
printf '      - {uses: actions/cache@v4}\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action in a flow-style step fails"

fresh_pr
printf '      - "uses": actions/cache@v4\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action under a double-quoted uses key fails"

fresh_pr
printf "      - 'uses': actions/cache@v4\n" >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action under a single-quoted uses key fails"

fresh_pr
printf '      - uses : actions/cache@v4\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action with a space before the colon fails"

fresh_pr
printf '      - {"uses": actions/cache@v4}\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action under a quoted key in a flow-style step fails"

fresh_pr
printf '      - "uses": actions/cache@%s\n      - uses : actions/cache@%s\n' "$SHA" "$SHA" >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard pass "pinned action under a quoted or spaced uses key passes"

fresh_pr
printf '  b:\n    steps: [{name: x, uses: actions/cache@v4}]\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "unpinned action in a flow-style list fails"

fresh_pr
printf '      - uses:\n          actions/cache@v4\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "a uses: value on the next line fails"

fresh_pr
printf '      - {uses: actions/cache@%s}\n' "$SHA" >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard pass "pinned action in a flow-style step passes"

fresh_pr
printf '      - uses: docker://alpine@%s\n' "$SHA" >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "docker action with a 40-hex tag instead of a sha256 digest fails"

fresh_pr
printf 'jobs:\n  a:\n    steps:\n      - uses: actions/cache@main\n' >"$W/.github/workflows/other.yaml"
commit_pr
run_guard fail "unpinned action in a .yaml workflow fails"

fresh_pr
mkdir -p "$W/.github/actions/setup"
printf 'runs:\n  using: composite\n  steps:\n    - uses: foo/bar@v3\n' >"$W/.github/actions/setup/action.yml"
commit_pr
run_guard fail "unpinned action in a composite action fails"

fresh_pr
mkdir -p "$W/.github/actions/setup"
printf 'runs:\n  using: composite\n  steps:\n    - uses: "foo/bar@%s" # v3\n' "$SHA" >"$W/.github/actions/setup/action.yml"
commit_pr
run_guard pass "pinned action in a composite action passes"

fresh_pr
printf '      - uses: docker://alpine:3.20\n' >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard fail "docker action without a digest fails"

fresh_pr
printf '      - uses: docker://alpine@sha256:%s%s\n' "$SHA" "0123456789abcdef01234567" >>"$W/.github/workflows/ci.yml"
commit_pr
run_guard pass "docker action with a digest passes"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf 'fn hook() {\n    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, None, None, 0) };\n}\n' >"$W/src-tauri/src/keys.rs"
commit_pr
run_guard fail "a global keyboard hook in src-tauri fails"

fresh_pr
printf 'use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;\n' >"$W/crates/nyx-core/src/peek.rs"
commit_pr
run_guard fail "an anti-cheat API on line 1 of a file fails"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf '// ci-guard: allow-anticheat-api a test string, never called\nconst S: &str = "ReadProcessMemory";\n// ReadProcessMemory in a comment\n' >"$W/src-tauri/src/note.rs"
commit_pr
run_guard pass "an allowed or commented anti-cheat API name passes"

CI_YML="$W/.github/workflows/ci.yml"

fresh_pr
sed -i "/^  ci-gate:/,/^  auto-merge:/s/^    if: .*/    if: needs.changes.outputs.code == 'true'/" "$CI_YML"
commit_pr
run_guard fail "a ci-gate that skips on a changes output is rejected"

fresh_pr
sed -i '/^  ci-gate:/,/^  auto-merge:/s/^    if: .*/    if: success()/' "$CI_YML"
commit_pr
run_guard fail "a ci-gate without !cancelled() is rejected"

fresh_pr
sed -i '/^  ci-gate:/,/^  auto-merge:/{/run: exit 1/d}' "$CI_YML"
commit_pr
run_guard fail "a ci-gate without the step that fails on a failed changes job is rejected"

fresh_pr
sed -i 's/^    needs: \[changes, rust-lint, ui, a\]/    needs: [changes, rust-lint, a]/' "$CI_YML"
commit_pr
run_guard fail "a job missing from ci-gate's needs is rejected"

fresh_pr
sed -i 's/^    needs: \[changes, rust-lint, ui, a\]/    needs: [rust-lint, ui, a]/' "$CI_YML"
commit_pr
run_guard fail "a ci-gate that does not wait on changes is rejected"

fresh_pr
sed -i 's/^  ci-gate:/  gate:/' "$CI_YML"
commit_pr
run_guard fail "a missing ci-gate job is rejected"

fresh_pr
printf 'const A: &str = include_str!("../../../../README.md");\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "embedding the root README, outside the embedded filter, fails"

fresh_pr
printf 'const A: &str = include_str!("../../../../docs/guide.txt");\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "embedding a file under docs/ fails"

fresh_pr
printf 'const A: &[u8] = include_bytes!(\n    "../../../../screenshots/home.png"\n);\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "embedding a screenshot with the path on the next line fails"

fresh_pr
printf 'const A: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"));\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "embedding Markdown through a computed path fails"

fresh_pr
printf 'const A: &str = include_str!("prompt.md");\nconst B: &str = include_str!("../../../../PRIVACY.md");\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard pass "embedding Markdown under crates/ and the root PRIVACY.md passes"

fresh_pr
sed -i "/- 'PRIVACY.md'/d" "$CI_YML"
commit_pr
run_guard fail "an embedded filter that drops a path is rejected"

# Tests read these two directories from disk when they run, so no
# include_str! names them and only the list in the guard keeps them covered.
fresh_pr
sed -i "/- 'docs\/compass\/\*\*'/d" "$CI_YML"
commit_pr
run_guard fail "an embedded filter without docs/compass/, which a test reads when it runs, is rejected"

fresh_pr
sed -i "/- 'docs\/eval\/\*\*'/d" "$CI_YML"
commit_pr
run_guard fail "an embedded filter without docs/eval/, which a test reads when it runs, is rejected"

fresh_pr
printf 'const A: &str = include_str!("../../../../docs/eval/golden.md");\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard pass "embedding a file under docs/eval/, which the embedded filter covers, passes"

fresh_pr
sed -i "/^      code: /s/ || steps.paths.outputs.embedded == 'true'//" "$CI_YML"
commit_pr
run_guard fail "a code output that ignores the embedded filter is rejected"

fresh_pr
sed -i "/^      rust: /s/ || steps.paths.outputs.embedded == 'true'//" "$CI_YML"
commit_pr
run_guard fail "a rust output that ignores the embedded filter is rejected"

# The Rust jobs and the test picker skip ui/ and changelog.d/, so crates may
# not embed from there; the shell (src-tauri/) may.
fresh_pr
printf 'const A: &str = include_str!("../../../../ui/src/paletteSynonyms.json");\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "a crate embedding a file under ui/ fails"

fresh_pr
printf 'const A: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../changelog.d/x.txt"));\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "a crate embedding from changelog.d/ through a computed path fails"

fresh_pr
mkdir -p "$W/src-tauri/src"
printf 'const A: &str = include_str!("../../ui/src/paletteSynonyms.json");\n' >"$W/src-tauri/src/frame.rs"
commit_pr
run_guard pass "the shell embedding a file under ui/ passes"

fresh_pr
printf 'const A: &str = include_str!(concat!(\n    env!("CARGO_MANIFEST_DIR"),\n    "/../../ui/src/paletteSynonyms.json"\n));\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "a crate embedding from ui/ through a computed path rustfmt split over lines fails"

fresh_pr
printf 'const A: &str = include_str!(concat!(\n    env!("CARGO_MANIFEST_DIR"),\n    "/../../README.md"\n));\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "embedding Markdown through a computed path rustfmt split over lines fails"

fresh_pr
printf 'const A: &str = include_str!(concat!(env!("OUT_DIR"), "/gui/strings.txt"));\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard pass "a computed path with gui/ in it is not taken for ui/"

REL_YML="$W/.github/workflows/release.yml"

fresh_pr
sed -i '/release-tag-check\.sh/d' "$REL_YML"
commit_pr
run_guard fail "release.yml building a tag without the tag check is rejected"

fresh_pr
sed -i -e '/release-tag-check\.sh/d' \
  -e '/exit 0$/a\            bash scripts/release-tag-check.sh "$GITHUB_REF_NAME" || exit 1' "$REL_YML"
commit_pr
run_guard fail "a tag check that runs after build=true is rejected"

fresh_pr
sed -i '/release-tag-check\.sh/s/|| exit 1$/|| true/' "$REL_YML"
commit_pr
run_guard fail "a tag check whose failure is ignored is rejected"

fresh_pr
sed -i 's/^\( *\)bash scripts\/release-tag-check/\1# bash scripts\/release-tag-check/' "$REL_YML"
commit_pr
run_guard fail "a commented-out tag check is rejected"

fresh_pr
sed -i '/^          if \[ "\$GITHUB_REF_TYPE" = tag \]; then$/i\          echo "build=true" >> "$GITHUB_OUTPUT"; exit 0' "$REL_YML"
commit_pr
run_guard fail "a plan step that sets build=true before the tag branch is rejected"

fresh_pr
sed -i 's/^  plan:/  decide:/' "$REL_YML"
commit_pr
run_guard fail "a release.yml without a plan job is rejected"

fresh_pr
"$REAL_GIT" -C "$W" mv "$REL_YML" "$W/.github/workflows/publish.yml"
commit_pr
run_guard fail "a missing release.yml is rejected"

fresh_pr
mkdir -p "$W/.github/workflows/unreadable.yml"
run_guard fail "unreadable workflow file fails"
rmdir "$W/.github/workflows/unreadable.yml"

fresh_pr
"$REAL_GIT" -C "$W" rm -q "$W/.github/workflows/ci.yml" "$REL_YML"
commit_pr
run_guard fail "no workflows at all fails"

# A missing guard directory must fail, never pass with zero guards.
fresh_pr
mv "$W/scripts/ci-guards.d" "$TMP/guards.bak"
run_guard fail "empty guard directory fails"
mv "$TMP/guards.bak" "$W/scripts/ci-guards.d"

fresh_pr
"$REAL_GIT" -C "$W" remote remove origin
printf '// x\n' >>"$W/crates/nyx-core/src/slash/mod.rs"
commit_pr
run_guard fail "unresolvable merge-base fails"
"$REAL_GIT" -C "$W" remote add origin "$TMP/origin.git"

# ---- scripts/install.sh: can it check the download? --------------------
# A bin folder with only the tools install.sh needs up to its signature check,
# a uname that says Apple silicon, and an openssl from OPENSSL_SHIM; no
# minisign, even where the runner has one.
IBIN="$TMP/install-bin"
mkdir -p "$IBIN" "$TMP/install-cfg" "$TMP/install-from"
for tool in dirname sed mktemp base64 tr rm cp cat head; do
  ln -sf "$(command -v "$tool")" "$IBIN/$tool"
done
printf '#!/bin/sh\ncase "$1" in -m) echo arm64 ;; *) echo Darwin ;; esac\n' >"$IBIN/uname"
# The LibreSSL in macOS 14 and 15: no Ed25519 with -rawin and no BLAKE2b.
cat >"$TMP/libressl-stock" <<'SH'
#!/bin/sh
[ "$1" = version ] && { echo "LibreSSL 3.3.6"; exit 0; }
echo "openssl: unknown option or algorithm" >&2; exit 1
SH
# A LibreSSL that can do both (here, the runner's own openssl behind it).
printf '#!/bin/sh\n[ "$1" = version ] && { echo "LibreSSL 4.1.0"; exit 0; }\nexec "%s" "$@"\n' \
  "$(command -v openssl)" >"$TMP/libressl-full"
chmod +x "$IBIN/uname" "$TMP/libressl-stock" "$TMP/libressl-full"

# run_install <expect: text in the output> <name> <openssl shim>
run_install() {
  local want="$1" name="$2" shim="$3" rc=0
  cp "$shim" "$IBIN/openssl"
  PATH="$IBIN" GROKHUB_CONFIG="$TMP/install-cfg" HOME="$TMP" \
    "$BASH" "$SRC/scripts/install.sh" --user --from-dir "$TMP/install-from" >"$TMP/out.log" 2>&1 || rc=$?
  if [[ $rc -ne 0 ]] && grep -qF -- "$want" "$TMP/out.log"; then
    echo "ok   $name"
    pass=$((pass + 1))
  else
    echo "FAIL $name (rc=$rc, expected the output to say: $want)"
    sed 's/^/    | /' "$TMP/out.log"
    failed=$((failed + 1))
  fi
}

run_install "brew install minisign" \
  "install.sh on a stock Apple silicon Mac asks for minisign with a macOS hint" "$TMP/libressl-stock"
if grep -q apt-get "$TMP/out.log"; then
  echo "FAIL install.sh gives a Mac a Linux hint"
  failed=$((failed + 1))
fi
if openssl version 2>/dev/null | grep -q '^OpenSSL [3-9]'; then
  run_install "has no SHA256SUMS" \
    "install.sh checks signatures with a LibreSSL that has Ed25519 and BLAKE2b" "$TMP/libressl-full"
fi

# ---- scripts/install.sh: legacy data folder and the installed uninstaller ----
# A full prebuilt install from --from-dir, piped into bash like the one-line
# install. The minisign shim accepts the signature; every tool that could
# reach this machine's services, processes or keychain is a stub.
FBIN="$TMP/full-bin"
FREL="$TMP/full-rel"
FHOME="$TMP/full-home"
mkdir -p "$FBIN" "$FREL" "$FHOME/.config/GrokHub"
printf '#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Linux ;; esac\n' >"$FBIN/uname"
for tool in minisign systemctl pkill secret-tool update-desktop-database; do
  printf '#!/bin/sh\nexit 0\n' >"$FBIN/$tool"
done
chmod +x "$FBIN"/*
printf '#!/bin/sh\nexit 0\n' >"$FREL/nyx-agent-v9.9.9-linux-amd64.AppImage"
(cd "$FREL" && { sha256sum ./*.AppImage 2>/dev/null || shasum -a 256 ./*.AppImage; } | sed 's| \./| |') >"$FREL/SHA256SUMS"
: >"$FREL/SHA256SUMS.minisig"
printf 'beta\n' >"$FHOME/.config/GrokHub/channel"
printf '{"theme":"ops"}' >"$FHOME/.config/GrokHub/shell.json"

full_env() {
  env -i PATH="$FBIN:/usr/bin:/bin" HOME="$FHOME" TMPDIR="$TMP" NYX_APP_BIN="" \
    XDG_RUNTIME_DIR="$TMP/no-run" "$@"
}
full_check() {
  local name="$1"
  shift
  if "$@"; then
    echo "ok   $name"
    pass=$((pass + 1))
  else
    echo "FAIL $name"
    sed 's/^/    | /' "$TMP/out.log"
    failed=$((failed + 1))
  fi
}
full_env "$BASH" -s -- --user --from-dir "$FREL" <"$SRC/scripts/install.sh" >"$TMP/out.log" 2>&1 || true
full_check "install.sh over legacy data creates no NyxAgent folder" test ! -e "$FHOME/.config/NyxAgent"
full_check "install.sh over legacy data keeps its channel" grep -q "(channel beta," "$TMP/out.log"
full_check "install.sh over legacy data keeps its settings" test "$(cat "$FHOME/.config/GrokHub/shell.json")" = '{"theme":"ops"}'
full_env "$BASH" -s -- --user --channel stable --from-dir "$FREL" <"$SRC/scripts/install.sh" >"$TMP/out.log" 2>&1 || true
full_check "install.sh writes a new channel to the legacy folder" test "$(cat "$FHOME/.config/GrokHub/channel")" = stable

full_check "a piped install leaves an uninstaller" test -x "$FHOME/.local/bin/nyx-agent-uninstall"
(cd "$FHOME" && full_env "$FHOME/.local/bin/nyx-agent-uninstall") >"$TMP/out.log" 2>&1 || true
full_check "the installed uninstaller removes the app" test ! -e "$FHOME/.local/bin/nyx-agent"
full_check "the installed uninstaller removes the data" test ! -e "$FHOME/.config/GrokHub"
full_check "the installed uninstaller removes itself" test ! -e "$FHOME/.local/bin/nyx-agent-uninstall"

# ---- scripts/catalog-hf-head.sh: a gone file fails, an unreachable host warns ----
mkdir -p "$TMP/hf-shim"
printf '[[model]]\nrepo = "org/one"\nfile = "a.gguf"\n[[model]]\nrepo = "org/two"\nfile = "b.gguf"\n' >"$TMP/hf-catalog.toml"
hf_case() {
  local want="$1" name="$2" body="$3"
  printf '#!/usr/bin/env bash\n%s\n' "$body" >"$TMP/hf-shim/curl"
  chmod +x "$TMP/hf-shim/curl"
  local got=pass
  PATH="$TMP/hf-shim:$PATH" bash "$SRC/scripts/catalog-hf-head.sh" "$TMP/hf-catalog.toml" >"$TMP/out.log" 2>&1 || got=fail
  if [[ "$got" == "$want" ]]; then
    echo "ok   $name"
    pass=$((pass + 1))
  else
    echo "FAIL $name (wanted $want, got $got)"
    sed 's/^/    | /' "$TMP/out.log"
    failed=$((failed + 1))
  fi
}
hf_case pass "catalog HF HEAD: every file answers 200" 'printf 200'
hf_case fail "catalog HF HEAD: a 404 file fails" 'for a in "$@"; do last=$a; done; [[ $last == *org/two* ]] && printf 404 || printf 200'
hf_case pass "catalog HF HEAD: an unreachable host warns, never fails" 'printf 000; echo "curl: (6) Could not resolve host" >&2; exit 6'

# ---- scripts/pii-guard: its own fixture tests (made-up test words) ------
if python3 "$SRC/scripts/pii-guard/test_pii_guard.py" >"$TMP/out.log" 2>&1; then
  echo "ok   pii-guard fixture tests"
  pass=$((pass + 1))
else
  echo "FAIL pii-guard fixture tests"
  sed 's/^/    | /' "$TMP/out.log"
  failed=$((failed + 1))
fi

echo "passed=$pass failed=$failed"
(( failed == 0 ))
