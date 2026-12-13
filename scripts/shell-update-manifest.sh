#!/usr/bin/env bash
# Writes the shell's self-update manifest, latest.json, for one release
# (LU-06). The Tauri updater plugin reads it: one entry per platform that can
# replace itself in place, each with the asset's download URL and its
# minisign signature (base64 of the .minisig file, the plugin's format).
#   linux-x86_64-appimage  nyx-agent-vX.Y.Z-linux-amd64.AppImage
#   linux-x86_64           same AppImage (alias for no-bundle / older clients)
#   linux-x86_64-deb       nyx-agent-vX.Y.Z-linux-amd64.deb (installed
#                          through pkexec dpkg -i)
#   windows-x86_64-nsis    Nyx-Agent-Setup-X.Y.Z.exe
#   windows-x86_64         same installer (alias for builds bundled with
#                          --no-binary-patching, which carry no stamped
#                          bundle type, and for older clients)
#   darwin-aarch64-app     nyx-agent-vX.Y.Z-macos-arm64.app.tar.gz, only
#                          when the release built macOS (a per-merge beta
#                          doesn't)
# Fails unless the Linux and Windows assets and their .minisig files sit in
# the directory, and when the macOS one is there without its .minisig.
#
#   scripts/shell-update-manifest.sh <dist dir> <tag> <owner/repo>
set -euo pipefail

dir="${1:?usage: shell-update-manifest.sh <dist dir> <tag> <owner/repo>}"
tag="${2:?usage: shell-update-manifest.sh <dist dir> <tag> <owner/repo>}"
repo="${3:?usage: shell-update-manifest.sh <dist dir> <tag> <owner/repo>}"

if [[ ! "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]]; then
  echo "shell-update-manifest: unsupported tag '$tag' (want vX.Y.Z or vX.Y.Z-beta.N)" >&2
  exit 2
fi
if [[ ! "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]]; then
  echo "shell-update-manifest: bad repo '$repo'" >&2
  exit 2
fi
ver="$(tr -d '[:space:]' < "$(cd "$(dirname "$0")/.." && pwd)/VERSION")"
# The manifest's version is the tag; the assets and the shell inside them say
# VERSION. A tag for another version would be offered forever, or never.
if [[ "${tag#v}" != "$ver" && "${tag#v}" != "$ver"-beta.* ]]; then
  echo "shell-update-manifest: tag '$tag' is not v$ver or v$ver-beta.N (VERSION is $ver)" >&2
  exit 2
fi

# one <platform key> <asset name>: the asset and its .minisig must exist.
entries=()
one() {
  local asset="$dir/$2"
  if [ ! -s "$asset" ]; then
    echo "shell-update-manifest: $asset is missing" >&2
    exit 1
  fi
  if [ ! -s "$asset.minisig" ]; then
    echo "shell-update-manifest: $(basename "$asset") has no .minisig" >&2
    exit 1
  fi
  entries+=("$1" "$(basename "$asset")" "$(base64 -w0 < "$asset.minisig")")
}
one linux-x86_64-appimage "nyx-agent-v$ver-linux-amd64.AppImage"
# Same bytes and signature as -appimage: builds without a stamped bundle type
# (and older updaters) look up linux-x86_64 before giving up.
one linux-x86_64 "nyx-agent-v$ver-linux-amd64.AppImage"
one linux-x86_64-deb "nyx-agent-v$ver-linux-amd64.deb"
one windows-x86_64-nsis "Nyx-Agent-Setup-$ver.exe"
# Same bytes and signature as -nsis: release.yml bundles Windows with
# --no-binary-patching (to keep the Authenticode signature), so the exe has no
# stamped bundle type and updaters from beta.1911 on look up only
# windows-x86_64.
one windows-x86_64 "Nyx-Agent-Setup-$ver.exe"
mac="nyx-agent-v$ver-macos-arm64.app.tar.gz"
if [ -e "$dir/$mac" ]; then
  one darwin-aarch64-app "$mac"
fi

python3 - "$dir/latest.json" "${tag#v}" "$tag" "$repo" "${entries[@]}" <<'PY'
import json, sys, datetime
out, version, tag, repo, *rest = sys.argv[1:]
platforms = {}
for key, name, sig in zip(rest[0::3], rest[1::3], rest[2::3]):
    platforms[key] = {
        "signature": sig,
        "url": f"https://github.com/{repo}/releases/download/{tag}/{name}",
    }
manifest = {
    "version": version,
    "notes": f"Nyx Agent {tag}",
    "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": platforms,
}
with open(out, "w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PY
echo "shell-update-manifest: $dir/latest.json ($tag)"
