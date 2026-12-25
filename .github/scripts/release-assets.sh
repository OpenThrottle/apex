#!/usr/bin/env bash
# Build a release's machine-readable assets (plan 01a2a1c2): the CLI tarball, release.json, SHA256SUMS
# and SHA256SUMS.sig.
#
#   release-assets.sh <version tag> <track> <bin dir> <dmg> <out dir>
#
# <bin dir> holds otd, ot and ot-mcp for this platform. Set OT_UPDATE_SIGNING_KEY to the text of the
# minisign secret key (made with `minisign -G -W`); without it the signature is skipped and the script
# says so (a local run). Everything lands in <out dir>. Needs minisign, tar and shasum or sha256sum.
set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "usage: release-assets.sh <vX.Y.Z> <nightly|stable> <bin dir> <dmg> <out dir>" >&2
  exit 2
fi
tag="$1" track="$2" bins="$3" dmg="$4" out="$5"
version="${tag#v}"
os="${OT_ASSET_OS:-macos}"
arch="${OT_ASSET_ARCH:-arm64}"

sha() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
size() { wc -c <"$1" | tr -d ' '; }

mkdir -p "$out"
tarball="ot-cli-$version-$os-$arch.tar.gz"
tar -C "$bins" -czf "$out/$tarball" otd ot ot-mcp
cp "$dmg" "$out/"
dmg_name="$(basename "$dmg")"

notes="${OT_RELEASE_NOTES:-}"
# Per-platform assets: name and size. The updater picks by `os` and `arch`.
jq -n \
  --arg version "$version" --arg track "$track" --arg notes "$notes" \
  --arg os "$os" --arg arch "$arch" \
  --arg dmg "$dmg_name" --argjson dmgSize "$(size "$out/$dmg_name")" \
  --arg cli "$tarball" --argjson cliSize "$(size "$out/$tarball")" \
  '{version: $version, track: $track, notes: $notes,
    platforms: [{os: $os, arch: $arch, assets: [
      {kind: "app", name: $dmg, size: $dmgSize},
      {kind: "cli", name: $cli, size: $cliSize}]}]}' >"$out/release.json"

# SHA256SUMS covers every asset an updater downloads, release.json included.
(cd "$out" && sha "$dmg_name" "$tarball" release.json >SHA256SUMS)

if [ -n "${OT_UPDATE_SIGNING_KEY:-}" ]; then
  key="$(mktemp)"
  trap 'rm -f "$key"' EXIT
  printf '%s\n' "$OT_UPDATE_SIGNING_KEY" >"$key"
  minisign -S -s "$key" -m "$out/SHA256SUMS" -x "$out/SHA256SUMS.sig" -t "OpenThrottle $tag" </dev/null
else
  echo "OT_UPDATE_SIGNING_KEY is not set: SHA256SUMS.sig was not made" >&2
fi
ls -l "$out"
