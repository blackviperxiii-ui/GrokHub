#!/usr/bin/env bash
# Install the Tauri shell (nyx-agent).
#
# By default this downloads the prebuilt app from the GitHub release, checks
# SHA256SUMS against its minisign signature and the download against
# SHA256SUMS, and installs it. Nothing is compiled, and it also runs piped:
#   curl -fsSL https://raw.githubusercontent.com/blackviperxiii-ui/GrokHub/main/scripts/install.sh | bash
# Linux x86_64 gets the AppImage, which updates itself from Settings ->
# Updates. An Apple silicon Mac gets the app from the .dmg.
#
#   --channel beta    the newest beta release (with --from-source, this
#                     clone's beta branch)
#   --channel stable  the newest stable release (main)
#   --version vX.Y.Z  that release instead of the newest one
#   --from-dir DIR    release files already downloaded to DIR (SHA256SUMS,
#                     SHA256SUMS.minisig and the app): same checks, no network
#   --from-source     build the shell and nyx-hub from this clone
#                     instead (needs Rust, npm and webkit2gtk-4.1)
#   --app shell       the Tauri shell, the only app since the egui cabin was
#                     retired
# The channel is remembered in $NYX_CONFIG/channel (falling back to
# $GROKHUB_CONFIG/channel, else ~/.config/NyxAgent/channel), so a plain
# ./scripts/install.sh --user and the in-app Update stay on it.
set -euo pipefail

# Piped into bash there is no script file and no clone.
SELF="${BASH_SOURCE[0]:-}"
ROOT=""
if [[ -n "$SELF" && -f "$SELF" ]]; then
  ROOT="$(cd "$(dirname "$SELF")/.." && pwd)"
fi
PREFIX="${PREFIX:-$HOME/.local}"
SYSTEM=0
CHANNEL=""
DRY_RUN=0
FROM_SOURCE=0
VERSION_PIN=""
FROM_DIR=""
REPO="blackviperxiii-ui/GrokHub"
# The release key, the same as packaging/minisign.pub. Every prebuilt
# download is checked against it.
RELEASE_PUBKEY="RWR4FhfLw4OqMXxiX+l3k/KmAVfsRzTpUD28zoz3HacmWPiwbTnyXgeD"
# Which app to build: the shell and the hub. An old cabin install moves over
# to the shell (see move_cabin_login below).
APP=shell

usage() {
  echo "usage: $0 [--user|--system] [--prefix=DIR] [--channel beta|stable] [--version vX.Y.Z] [--from-dir DIR] [--from-source] [--app shell] [--dry-run]"
}

set_channel() {
  case "$1" in
    beta|stable) CHANNEL="$1" ;;
    *)
      echo "error: --channel takes beta or stable, not '$1'" >&2
      exit 2
      ;;
  esac
}

set_app() {
  case "$1" in
    shell) APP="$1" ;;
    cabin|both)
      echo "error: the cabin was retired; --app takes only shell" >&2
      exit 2
      ;;
    *)
      echo "error: --app takes shell, not '$1'" >&2
      exit 2
      ;;
  esac
}

set_version() {
  if [[ "$1" =~ ^v?[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]]; then
    VERSION_PIN="v${1#v}"
  else
    echo "error: --version takes a release tag like v3.5.0, not '$1'" >&2
    exit 2
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) SYSTEM=0; PREFIX="${PREFIX:-$HOME/.local}" ;;
    --system) SYSTEM=1; PREFIX=/usr ;;
    --prefix=*) PREFIX="${1#--prefix=}" ;;
    --channel=*) set_channel "${1#--channel=}" ;;
    --channel)
      if [[ $# -lt 2 ]]; then
        echo "error: --channel takes beta or stable" >&2
        exit 2
      fi
      set_channel "$2"
      shift
      ;;
    --app=*) set_app "${1#--app=}" ;;
    --app)
      if [[ $# -lt 2 ]]; then
        echo "error: --app takes shell" >&2
        exit 2
      fi
      set_app "$2"
      shift
      ;;
    --from-source) FROM_SOURCE=1 ;;
    --version=*) set_version "${1#--version=}" ;;
    --version)
      if [[ $# -lt 2 ]]; then
        echo "error: --version takes a release tag like v3.5.0" >&2
        exit 2
      fi
      set_version "$2"
      shift
      ;;
    --from-dir=*) FROM_DIR="${1#--from-dir=}" ;;
    --from-dir)
      if [[ $# -lt 2 ]]; then
        echo "error: --from-dir takes a folder" >&2
        exit 2
      fi
      FROM_DIR="$2"
      shift
      ;;
    --dry-run) DRY_RUN=1 ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown arg: $1" >&2
      exit 2
      ;;
  esac
  shift
done

CONFIG_DIR="${NYX_CONFIG:-${GROKHUB_CONFIG:-$HOME/.config/NyxAgent}}"
RECEIPT="$CONFIG_DIR/channel"
SWITCH=0
if [[ -n "$CHANNEL" ]]; then
  SWITCH=1
else
  # No --channel: stay on the remembered channel (stable when there is none).
  CHANNEL="$(sed -n '/[^[:space:]]/{s/[[:space:]]//g;p;q;}' "$RECEIPT" 2>/dev/null || true)"
  case "$CHANNEL" in
    beta|stable) ;;
    *) CHANNEL=stable ;;
  esac
fi
if [[ "$CHANNEL" == beta ]]; then BRANCH=beta; else BRANCH=main; fi

MODE=prebuilt
if [[ "$FROM_SOURCE" -eq 1 ]]; then
  MODE=source
  if [[ -n "$VERSION_PIN" || -n "$FROM_DIR" ]]; then
    echo "error: --version and --from-dir pick a prebuilt release; leave them out with --from-source" >&2
    exit 2
  fi
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  echo "channel=$CHANNEL branch=$BRANCH switch=$SWITCH prefix=$PREFIX receipt=$RECEIPT app=$APP mode=$MODE"
  exit 0
fi

# ---- prebuilt install --------------------------------------------------

say() { echo "install: $*"; }
die() { echo "error: $*" >&2; exit 1; }

# minisig_ok FILE SIG: FILE is signed by the release key. Uses minisign when
# it is installed, otherwise OpenSSL 3 (Ed25519, plus BLAKE2b-512 for
# minisign's prehashed "ED" signatures). Both the file signature and the
# trusted comment's global signature must verify.
minisig_ok() {
  local file="$1" sig="$2"
  if command -v minisign >/dev/null 2>&1; then
    minisign -V -q -P "$RELEASE_PUBKEY" -m "$file" -x "$sig" >/dev/null 2>&1
    return
  fi
  local t trusted alg ok=1
  t="$(mktemp -d)"
  trusted="$(sed -n 3p "$sig")"
  if [[ "$trusted" == "trusted comment: "* ]] &&
    printf '%s' "$RELEASE_PUBKEY" | base64 -d >"$t/pub" 2>/dev/null &&
    sed -n 2p "$sig" | base64 -d >"$t/line" 2>/dev/null &&
    sed -n 4p "$sig" | base64 -d >"$t/global" 2>/dev/null &&
    [[ "$(wc -c <"$t/pub" | tr -d ' ')" == 42 ]] &&
    [[ "$(wc -c <"$t/line" | tr -d ' ')" == 74 ]] &&
    [[ "$(wc -c <"$t/global" | tr -d ' ')" == 64 ]] &&
    [[ "$(head -c 2 "$t/pub")" == Ed ]] &&
    cmp -s <(tail -c +3 "$t/pub" | head -c 8) <(tail -c +3 "$t/line" | head -c 8); then
    # An Ed25519 public key as DER: the fixed SPKI prefix, then its 32 bytes.
    { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; tail -c 32 "$t/pub"; } >"$t/der"
    tail -c 64 "$t/line" >"$t/sig"
    { cat "$t/sig"; printf '%s' "${trusted#trusted comment: }"; } >"$t/gmsg"
    alg="$(head -c 2 "$t/line")"
    if [[ "$alg" == ED ]]; then
      openssl dgst -blake2b512 -binary "$file" >"$t/msg" 2>/dev/null || alg=bad
    elif [[ "$alg" == Ed ]]; then
      cp -- "$file" "$t/msg"
    fi
    if [[ "$alg" == ED || "$alg" == Ed ]] &&
      openssl pkey -pubin -inform DER -in "$t/der" -out "$t/pem" 2>/dev/null &&
      openssl pkeyutl -verify -pubin -inkey "$t/pem" -rawin -in "$t/msg" -sigfile "$t/sig" >/dev/null 2>&1 &&
      openssl pkeyutl -verify -pubin -inkey "$t/pem" -rawin -in "$t/gmsg" -sigfile "$t/global" >/dev/null 2>&1; then
      ok=0
    fi
  fi
  rm -rf "${t:?}"
  return "$ok"
}

# can_check_signatures: minisign is installed, or this openssl does what
# minisig_ok needs. The openssl is tried on known answers (RFC 8032 test 2 for
# Ed25519 with -rawin, RFC 7693's BLAKE2b-512 of "abc") rather than read from
# its version, so OpenSSL 3 and any LibreSSL with both pass, and the LibreSSL
# that ships with macOS (neither) doesn't.
can_check_signatures() {
  command -v minisign >/dev/null 2>&1 && return 0
  command -v openssl >/dev/null 2>&1 || return 1
  local t ok=1
  t="$(mktemp -d)"
  if printf '%s' 'MCowBQYDK2VwAyEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=' | base64 -d >"$t/der" 2>/dev/null &&
    printf '%s' 'kqAJqfDUyrhyDoILX2QlQKKye1QWUD+Ps3YiI+vbadoIWsHkPhWZbkWPNhPQ8R2MOHsurrQwKu6wDSkWErsMAA==' | base64 -d >"$t/sig" 2>/dev/null &&
    printf 'r' >"$t/msg" && printf 'abc' >"$t/abc" &&
    openssl pkey -pubin -inform DER -in "$t/der" -out "$t/pem" >/dev/null 2>&1 &&
    openssl pkeyutl -verify -pubin -inkey "$t/pem" -rawin -in "$t/msg" -sigfile "$t/sig" >/dev/null 2>&1 &&
    openssl dgst -blake2b512 -binary "$t/abc" >"$t/b2" 2>/dev/null &&
    [[ "$(base64 <"$t/b2" | tr -d '\n')" == 'uoClP5gcTQ1qJ5e2nxL26UwhLxRoWsS3SxK7b9v/otF9h8U5Kqt5LcJS1d5FM8yVGNOKqNvxklq5I4bt1ACZIw==' ]]; then
    ok=0
  fi
  rm -rf "${t:?}"
  return "$ok"
}

# What to install so the download can be checked, for this computer.
signature_tool_hint() {
  if [[ "$(uname -s)" == Darwin ]]; then
    echo "checking the download needs minisign, and the openssl that comes with macOS can't check its signatures; install minisign (brew install minisign) and run this again"
  else
    echo "checking the download needs minisign or OpenSSL 3; install one (for example sudo apt-get install minisign) and run this again"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -- "$1" | cut -d' ' -f1
  else
    shasum -a 256 -- "$1" | cut -d' ' -f1
  fi
}

# The newest release tag on the channel.
latest_tag() {
  local url tag=""
  if [[ "$CHANNEL" == stable ]]; then
    url="$(curl -fsSLI --proto '=https' --tlsv1.2 -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")" ||
      die "couldn't reach GitHub to find the newest release"
    tag="${url##*/tag/}"
  else
    tag="$(curl -fsSL --proto '=https' --tlsv1.2 "https://api.github.com/repos/$REPO/releases?per_page=20" |
      sed -n 's/^[[:space:]]*"tag_name":[[:space:]]*"\(v[0-9.]*-beta\.[0-9]*\)".*/\1/p' | head -n1)" ||
      die "couldn't reach GitHub to find the newest beta"
  fi
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]] || die "couldn't find a $CHANNEL release"
  printf '%s\n' "$tag"
}

# fetch NAME: the release file NAME into $WORK, from --from-dir or GitHub.
fetch() {
  if [[ -n "$FROM_DIR" ]]; then
    [[ -f "$FROM_DIR/$1" ]] || die "$FROM_DIR has no $1"
    cp -- "$FROM_DIR/$1" "$WORK/$1"
  else
    curl -fsSL --retry 3 --proto '=https' --tlsv1.2 -o "$WORK/$1" \
      "https://github.com/$REPO/releases/download/$TAG/$1" || die "couldn't download $1 from $TAG"
  fi
}

install_prebuilt() {
  local os arch pattern legacy_pattern asset want got
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os/$arch" in
    Linux/x86_64)
      pattern='nyx-agent-v[^ ]*-linux-amd64[.]AppImage'
      legacy_pattern='grokhub-shell-v[^ ]*-linux-amd64[.]AppImage'
      ;;
    Darwin/arm64)
      pattern='nyx-agent-v[^ ]*-macos-arm64[.]dmg'
      legacy_pattern='grokhub-shell-v[^ ]*-macos-arm64[.]dmg'
      ;;
    *) die "there is no prebuilt app for $os $arch yet; run scripts/install.sh --from-source in a clone" ;;
  esac
  can_check_signatures || die "$(signature_tool_hint)"
  [[ -n "$FROM_DIR" ]] || command -v curl >/dev/null 2>&1 || die "downloading needs curl"
  if [[ "$SYSTEM" -eq 1 && "$(id -u)" -ne 0 ]]; then
    die "--system needs root"
  fi

  WORK="$(mktemp -d)"
  trap 'rm -rf "${WORK:?}"' EXIT
  if [[ -n "$FROM_DIR" ]]; then
    TAG="${VERSION_PIN:-local files}"
    say "checking the release files in $FROM_DIR"
  else
    TAG="${VERSION_PIN:-$(latest_tag)}"
    say "$CHANNEL release $TAG"
  fi
  fetch SHA256SUMS
  fetch SHA256SUMS.minisig
  minisig_ok "$WORK/SHA256SUMS" "$WORK/SHA256SUMS.minisig" ||
    die "SHA256SUMS isn't signed by the release key; nothing was installed"
  read -r want asset < <(grep -E "^[0-9a-f]{64}  $pattern\$" "$WORK/SHA256SUMS" | head -n1) || true
  if [[ -z "${asset:-}" ]]; then
    read -r want asset < <(grep -E "^[0-9a-f]{64}  $legacy_pattern\$" "$WORK/SHA256SUMS" | head -n1) || true
  fi
  [[ -n "${asset:-}" ]] || die "that release has no prebuilt app for $os $arch; run scripts/install.sh --from-source in a clone"
  fetch "$asset"
  got="$(sha256_of "$WORK/$asset")"
  [[ "$got" == "$want" ]] || die "$asset doesn't match SHA256SUMS; nothing was installed"
  say "verified $asset"

  case "$os" in
    Linux) place_appimage "$WORK/$asset" ;;
    Darwin) place_mac_app "$WORK/$asset" ;;
  esac

  mkdir -p "$CONFIG_DIR"
  printf '%s\n' "$CHANNEL" >"$RECEIPT"
  # This copy isn't built from a clone, so the app mustn't send the user back
  # to one to update it.
  rm -f "$CONFIG_DIR/source"
  [[ "$SWITCH" -eq 0 ]] || rm -f "$CONFIG_DIR/channel.beta-since"
}

# The AppImage is the program; it replaces itself when it updates.
place_appimage() {
  local bin="$PREFIX/bin/nyx-agent"
  mkdir -p "$PREFIX/bin"
  # Copy beside the old one, then rename over it, so a failed copy never
  # leaves a half-written app.
  install -m755 "$1" "$PREFIX/bin/.nyx-agent.new"
  mv -f "$PREFIX/bin/.nyx-agent.new" "$bin"
  local entry="$PREFIX/share/applications/nyx-agent.desktop"
  if [[ -n "$ROOT" && -f "$ROOT/packaging/nyx-agent.desktop" ]]; then
    install_desktop_entry "$ROOT/packaging/nyx-agent.desktop" "$entry" "$bin"
  else
    mkdir -p "$(dirname "$entry")"
    printf '[Desktop Entry]\nType=Application\nName=Nyx Agent\nExec=%s %%u\nTryExec=%s\nIcon=grokhub\nMimeType=x-scheme-handler/nyx;x-scheme-handler/loadout;\nCategories=Utility;\nTerminal=false\n' \
      "$bin" "$bin" >"$entry"
  fi
  rm -f "$PREFIX/share/applications/grokhub-shell.desktop"
  if [[ -n "$ROOT" && -f "$ROOT/packaging/grokhub.svg" ]]; then
    install -Dm644 "$ROOT/packaging/grokhub.svg" "$PREFIX/share/icons/hicolor/scalable/apps/grokhub.svg"
  fi
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
  fi
  echo "installed $bin (channel $CHANNEL, $TAG)"
  [[ "$SYSTEM" -eq 1 ]] || echo "ensure $PREFIX/bin is on PATH"
}

place_mac_app() {
  local mnt="$WORK/mnt" app name dest
  mkdir -p "$mnt"
  hdiutil attach -nobrowse -readonly -quiet -mountpoint "$mnt" "$1" || die "couldn't open $1"
  app="$(find "$mnt" -maxdepth 1 -name '*.app' -print -quit)"
  if [[ -z "$app" ]]; then
    hdiutil detach -quiet "$mnt" || true
    die "$1 has no app in it"
  fi
  if [[ "$SYSTEM" -eq 1 ]]; then dest=/Applications; else dest="$HOME/Applications"; fi
  name="$(basename "$app")"
  mkdir -p "$dest"
  rm -rf "${dest:?}/.${name:?}.new"
  if ! cp -R "$app" "$dest/.$name.new"; then
    hdiutil detach -quiet "$mnt" || true
    rm -rf "${dest:?}/.${name:?}.new"
    die "couldn't copy $name from $1"
  fi
  hdiutil detach -quiet "$mnt" || true
  # Swap in the new app with renames, so a failed copy leaves the old one.
  rm -rf "${dest:?}/${name:?}.old"
  [[ ! -e "$dest/$name" ]] || mv "$dest/$name" "$dest/$name.old"
  mv "$dest/.$name.new" "$dest/$name"
  rm -rf "${dest:?}/${name:?}.old"
  echo "installed $dest/$name (channel $CHANNEL, $TAG)"
}

install_desktop_entry() {
  local src="$1"
  local dst="$2"
  local bin="$3"
  local name tmp esc_bin
  name="$(basename "$bin")"
  esc_bin="${bin//\\/\\\\}"
  esc_bin="${esc_bin//&/\\&}"
  esc_bin="${esc_bin//|/\\|}"
  tmp="$(mktemp)"
  sed -e "s|^Exec=${name}\\( %u\\)\\?\$|Exec=${esc_bin} %u|" \
      -e "s|^TryExec=${name}\$|TryExec=${esc_bin}|" \
      "$src" >"$tmp"
  install -Dm644 "$tmp" "$dst"
  rm -f "$tmp"
}

if [[ "$MODE" == prebuilt ]]; then
  install_prebuilt
  exit 0
fi

# ---- build from this clone (--from-source) --------------------------------

[[ -n "$ROOT" && -e "$ROOT/.git" ]] ||
  die "--from-source builds a clone: git clone https://github.com/$REPO, then run scripts/install.sh --from-source there"

if [[ "$SYSTEM" -eq 1 && "$(id -u)" -ne 0 ]]; then
  echo "error: --system needs root" >&2
  exit 1
fi

cd "$ROOT"
if [[ "$SWITCH" -eq 0 ]]; then
  # The remembered channel must match the checkout, or the build is labeled
  # for one channel while it holds the other.
  # Run this before the shell dep check so a wrong-channel clone still gets the
  # channel refusal (not a webkit/npm missing-deps message).
  CUR="$(git symbolic-ref -q --short HEAD 2>/dev/null || true)"
  if [[ ( "$CUR" == main || "$CUR" == beta ) && "$CUR" != "$BRANCH" ]]; then
    if [[ "$CUR" == beta ]]; then OTHER=beta; else OTHER=stable; fi
    echo "error: $ROOT is on $CUR but the $CHANNEL channel builds $BRANCH; run with --channel $OTHER to switch, or git checkout $BRANCH" >&2
    exit 1
  fi
fi

# The shell builds its web UI with npm and links the system webview. Stop
# before git or cargo when either is missing, rather than halfway through.
missing=()
command -v npm >/dev/null 2>&1 || missing+=(npm)
if command -v pkg-config >/dev/null 2>&1 && ! pkg-config --exists webkit2gtk-4.1; then
  missing+=(webkit2gtk-4.1)
fi
# The optional alert chime links ALSA.
if command -v pkg-config >/dev/null 2>&1 && ! pkg-config --exists alsa; then
  missing+=(alsa)
fi
if [[ "${#missing[@]}" -gt 0 ]]; then
  echo "error: the shell needs: ${missing[*]}" >&2
  echo "  Arch: sudo pacman -S --needed nodejs npm webkit2gtk-4.1 alsa-lib" >&2
  echo "  Debian/Ubuntu: sudo apt-get install nodejs npm libwebkit2gtk-4.1-dev libasound2-dev" >&2
  exit 1
fi

if [[ "$SWITCH" -eq 1 ]]; then
  CHANGED="$(git status --porcelain --untracked-files=no)"
  if [[ "$CHANGED" == " M Cargo.lock" ]]; then
    # A lone Cargo.lock rewrite comes from a cargo or rust-analyzer run without
    # --locked, not from someone's edit. Set it aside under a name so it can be
    # found again (git stash list). Never touch any other change.
    STASH_MSG="grokhub install.sh: Cargo.lock set aside before --channel $CHANNEL"
    git stash push -q -m "$STASH_MSG" -- Cargo.lock
    echo "set aside a tool-made Cargo.lock change (git stash list: $STASH_MSG)"
  elif [[ -n "$CHANGED" ]]; then
    echo "error: $ROOT has uncommitted changes; commit or stash them before --channel $CHANNEL" >&2
    echo "changed files:" >&2
    printf '%s\n' "$CHANGED" >&2
    exit 1
  fi
  # Single-branch / shallow / fork clones often lack origin/$BRANCH until we
  # fetch it by refspec. Add the refspec when missing; never drop others.
  if ! git config --get-all remote.origin.fetch 2>/dev/null | grep -Fq "refs/heads/$BRANCH:"; then
    git config --add remote.origin.fetch "+refs/heads/$BRANCH:refs/remotes/origin/$BRANCH"
  fi
  git fetch origin "+refs/heads/$BRANCH:refs/remotes/origin/$BRANCH"
  if ! git show-ref --verify --quiet "refs/remotes/origin/$BRANCH"; then
    echo "error: origin/$BRANCH not found after fetch — is the remote a GrokHub fork with that branch?" >&2
    exit 1
  fi
  # Missing local branch (single-branch / shallow): create it tracking origin.
  # Existing local branch: never `checkout -B` (that drops local commits). Refuse
  # when HEAD is not an ancestor of origin/$BRANCH (ahead or diverged); otherwise
  # fast-forward onto the tip.
  if git show-ref --verify --quiet "refs/heads/$BRANCH"; then
    git checkout "$BRANCH"
    if ! git merge-base --is-ancestor HEAD "origin/$BRANCH"; then
      echo "error: local $BRANCH has commits that are not on origin/$BRANCH; sort that out by hand" >&2
      exit 1
    fi
    if ! git merge --ff-only "origin/$BRANCH"; then
      echo "error: local $BRANCH has commits that are not on origin/$BRANCH; sort that out by hand" >&2
      exit 1
    fi
    git branch --set-upstream-to="origin/$BRANCH" "$BRANCH" >/dev/null 2>&1 || true
  else
    git checkout -B "$BRANCH" --track "origin/$BRANCH"
  fi
  echo "channel $CHANNEL: $(git rev-parse --short=7 HEAD) on $BRANCH"
fi

# The tauri CLI runs cargo from src-tauri, so a relative target dir would
# land somewhere else for the shell; make it absolute first (same as the
# PKGBUILDs). After `cd "$ROOT"` above, a relative value resolves against
# the clone root.
[[ -z "${CARGO_TARGET_DIR:-}" ]] || export CARGO_TARGET_DIR="$(realpath -m "$CARGO_TARGET_DIR")"
GROKHUB_CHANNEL="$CHANNEL" cargo build --release --locked -p nyx-hub
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
# src-tauri is its own workspace, so its build lands in src-tauri/target
# unless CARGO_TARGET_DIR points both builds at one folder.
npm ci --prefix "$ROOT/ui"
GROKHUB_CHANNEL="$CHANNEL" "$ROOT/ui/node_modules/.bin/tauri" build --no-bundle -- --locked
SHELL_TARGET="${CARGO_TARGET_DIR:-$ROOT/src-tauri/target}"

install -Dm755 "$TARGET/release/nyx-hub" "$PREFIX/bin/nyx-hub"
# The renamed-binary shim: old `grokhub --mcp-*` / `--doctor` configs keep
# working for at least one release. It replaces an old cabin binary here.
install -Dm755 "$TARGET/release/grokhub" "$PREFIX/bin/grokhub"
install -Dm755 "$SHELL_TARGET/release/nyx-agent" "$PREFIX/bin/nyx-agent"
install_desktop_entry \
  "$ROOT/packaging/nyx-agent.desktop" \
  "$PREFIX/share/applications/nyx-agent.desktop" \
  "$PREFIX/bin/nyx-agent"
rm -f "$PREFIX/share/applications/grokhub-shell.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi
install -Dm644 "$ROOT/packaging/grokhub.svg" \
  "$PREFIX/share/icons/hicolor/scalable/apps/grokhub.svg"
if [[ -d "$ROOT/packaging/icons/hicolor" ]]; then
  mkdir -p "$PREFIX/share/icons/hicolor"
  cp -a "$ROOT/packaging/icons/hicolor/." "$PREFIX/share/icons/hicolor/"
fi

# A cabin install that started at login through grokhub.service starts the
# shell at login instead: the same autostart entry the shell's own Start at
# login switch writes (named after the product, Exec with --autostart), so the
# switch shows it as on. The unit is turned off, not deleted, and the cabin
# binary stays where it is. Only for a shell-only user install.
move_cabin_login() {
  local unit="$HOME/.config/systemd/user/grokhub.service"
  [[ "$SYSTEM" -eq 0 ]] || return 0
  [[ -f "$unit" ]] || return 0
  local enabled=0
  if [[ -e "$HOME/.config/systemd/user/graphical-session.target.wants/grokhub.service" ]]; then
    enabled=1
  fi
  if command -v systemctl >/dev/null 2>&1; then
    if systemctl --user is-enabled grokhub.service >/dev/null 2>&1; then
      enabled=1
    fi
    systemctl --user disable grokhub.service >/dev/null 2>&1 || true
  fi
  [[ "$enabled" -eq 1 ]] || return 0
  local product
  product="$(sed -n 's/^[[:space:]]*"productName":[[:space:]]*"\([^"]*\)".*/\1/p' "$ROOT/brand/brand.json" | head -n1)"
  [[ -n "$product" ]] || return 0
  local entry="$HOME/.config/autostart/$product.desktop"
  if [[ ! -f "$entry" ]]; then
    mkdir -p "$(dirname "$entry")"
    printf '[Desktop Entry]\nType=Application\nVersion=1.0\nName=%s\nComment=%s startup script\nExec=%s --autostart\nStartupNotify=false\nTerminal=false' \
      "$product" "$product" "$PREFIX/bin/nyx-agent" >"$entry"
  fi
  echo "moved start at login from the cabin to the shell ($entry)"
}

if [[ "$SYSTEM" -eq 0 ]]; then
  install -Dm644 "$ROOT/packaging/systemd/nyx-hub.service" \
    "$HOME/.config/systemd/user/nyx-hub.service"
  # The shell starts at login through its own Settings switch (the autostart
  # plugin), so it gets no unit here.
fi

# Overlay-safe package install. Never fail the overlay if sudo/pkg is
# missing. Never call sudo without a TTY; remember a declined prompt.
PKG_SKIP_FILE="$CONFIG_DIR/skip-pkg-prompt"
try_pkgs() {
  local kind="$1"
  shift
  if [[ "$#" -eq 0 ]]; then
    return 0
  fi
  if [[ "$(id -u)" -eq 0 ]]; then
    "$@" || echo "pkgs: $kind $*"
    return 0
  fi
  if [[ ! -t 0 ]]; then
    echo "pkgs: skipped (no TTY). Run: sudo $*"
    return 0
  fi
  if [[ -f "$PKG_SKIP_FILE" ]]; then
    echo "pkgs: skipped (you declined earlier). Run: sudo $*"
    return 0
  fi
  echo "Nyx Agent needs packages: $*"
  echo -n "Install with sudo now? [y/N] "
  local ans=
  read -r ans || ans=
  case "$ans" in
    y|Y|yes|YES)
      sudo "$@" || echo "pkgs: sudo $kind $*"
      ;;
    *)
      mkdir -p "$(dirname "$PKG_SKIP_FILE")"
      : >"$PKG_SKIP_FILE"
      echo "pkgs: skipped. Run: sudo $*"
      ;;
  esac
}

# Voice / Imagine still need ffmpeg and alsa. Skip when already installed.
if command -v pacman >/dev/null; then
  if pacman -Q ffmpeg alsa-utils >/dev/null 2>&1; then
    :
  else
    try_pkgs pacman pacman -S --needed ffmpeg alsa-utils
  fi
elif command -v apt-get >/dev/null; then
  if dpkg -s ffmpeg alsa-utils >/dev/null 2>&1; then
    :
  else
    try_pkgs apt-get apt-get install -y ffmpeg alsa-utils
  fi
elif command -v dnf >/dev/null; then
  if rpm -q ffmpeg alsa-utils >/dev/null 2>&1; then
    :
  else
    try_pkgs dnf dnf install -y ffmpeg alsa-utils
  fi
fi

if command -v systemctl >/dev/null && [[ "$SYSTEM" -eq 0 ]]; then
  systemctl --user daemon-reload >/dev/null 2>&1 || true
  systemctl --user disable --now grokhub-hub.service >/dev/null 2>&1 || true
  systemctl --user enable --now nyx-hub.service >/dev/null 2>&1 || true
fi

move_cabin_login

mkdir -p "$CONFIG_DIR"
printf '%s\n' "$ROOT" > "$CONFIG_DIR/source"
printf '%s\n' "$CHANNEL" > "$RECEIPT"
if [[ "$SWITCH" -eq 1 ]]; then
  # A switch drops the old cabin's Beta auto-off baseline, which nothing
  # writes any more.
  rm -f "$CONFIG_DIR/channel.beta-since"
fi

echo "installed $PREFIX/bin/nyx-agent (channel $CHANNEL)"
echo "installed $PREFIX/bin/nyx-hub"
echo "installed $PREFIX/bin/grokhub (renamed-binary shim)"
if [[ "$SYSTEM" -eq 0 ]]; then
  echo "ensure $PREFIX/bin is on PATH"
fi
