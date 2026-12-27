#!/usr/bin/env bash
# Make a release's machine-readable assets (plan 01a2a1c2) for every platform it holds: release.json,
# SHA256SUMS and SHA256SUMS.sig.
#
#   release-assets.sh <version tag> <track> <dir> <os>-<arch>...
#
# <dir> already holds each platform's app and CLI tarball (OpenThrottle-<v>-macos-arm64.dmg and
# ot-cli-<v>-macos-arm64.tar.gz for macos-arm64), and the three files are written beside them. A
# missing file fails, so a release never lists a platform it does not have. Set OT_UPDATE_SIGNING_KEY
# to the text of the minisign secret key (made with `minisign -G -W`); without it the signature is
# skipped and the script says so (a local run). Needs jq, minisign and shasum or sha256sum.
set -euo pipefail

if [ "$#" -lt 4 ]; then
  echo "usage: release-assets.sh <vX.Y.Z> <nightly|stable> <dir> <os>-<arch>..." >&2
  exit 2
fi
tag="$1" track="$2" dir="$3"
shift 3
version="${tag#v}"
# package-dioxus names the DMG for the bundle version, which has no suffix: 1.2.3 for v1.2.3-rc.1.
bundle_version="${version%%-*}"

sha() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
size() { wc -c <"$1" | tr -d ' '; }

cd "$dir"
files=()
platforms="[]"
for platform in "$@"; do
  os="${platform%%-*}" arch="${platform#*-}"
  case "$os" in
    macos) app="OpenThrottle-$bundle_version-$platform.dmg" ;;
    *) echo "release-assets.sh: no app package is known for $platform" >&2; exit 2 ;;
  esac
  cli="ot-cli-$version-$platform.tar.gz"
  for file in "$app" "$cli"; do
    [ -f "$file" ] || { echo "release-assets.sh: $file is missing from $dir" >&2; exit 1; }
  done
  files+=("$app" "$cli")
  # Per-platform assets: name and size. The updater picks by `os` and `arch`.
  platforms="$(jq \
    --arg os "$os" --arg arch "$arch" \
    --arg app "$app" --argjson appSize "$(size "$app")" \
    --arg cli "$cli" --argjson cliSize "$(size "$cli")" \
    '. + [{os: $os, arch: $arch, assets: [
      {kind: "app", name: $app, size: $appSize},
      {kind: "cli", name: $cli, size: $cliSize}]}]' <<<"$platforms")"
done
jq -n --arg version "$version" --arg track "$track" --arg notes "${OT_RELEASE_NOTES:-}" \
  --argjson platforms "$platforms" \
  '{version: $version, track: $track, notes: $notes, platforms: $platforms}' >release.json

# SHA256SUMS covers every asset an updater downloads, release.json included.
sha "${files[@]}" release.json >SHA256SUMS

if [ -n "${OT_UPDATE_SIGNING_KEY:-}" ]; then
  key="$(mktemp)"
  trap 'rm -f "$key"' EXIT
  printf '%s\n' "$OT_UPDATE_SIGNING_KEY" >"$key"
  minisign -S -s "$key" -m SHA256SUMS -x SHA256SUMS.sig -t "OpenThrottle $tag" </dev/null
else
  echo "OT_UPDATE_SIGNING_KEY is not set: SHA256SUMS.sig was not made" >&2
fi
ls -l
