#!/usr/bin/env bash
# Set a cask's version and sha256: bump-cask.sh <cask.rb> <version> <sha256>
#
# Changes nothing and succeeds when the cask has a newer version already, so publishing an old
# release late never moves users back. Fails, leaving the file alone, unless the cask has exactly
# one `version "…"` and one `sha256 "…"` line.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: bump-cask.sh <cask.rb> <version> <sha256>" >&2
  exit 2
fi
cask="$1" version="$2" sha="$3"

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a release version: $version" >&2; exit 1; }
[[ "$sha" =~ ^[0-9a-f]{64}$ ]] || { echo "not a sha256: $sha" >&2; exit 1; }

version_line='^[[:space:]]*version "[^"]*"$'
sha_line='^[[:space:]]*sha256 "[^"]*"$'
for line in "$version_line" "$sha_line"; do
  count="$(grep -cE "$line" "$cask" || true)"
  [ "$count" = 1 ] || { echo "$cask: expected one line matching $line, found $count" >&2; exit 1; }
done

current="$(sed -nE 's/^[[:space:]]*version "([^"]*)"$/\1/p' "$cask")"
newest="$(printf '%s\n%s\n' "$current" "$version" | sort -t. -k1,1n -k2,2n -k3,3n | tail -1)"
if [ "$newest" != "$version" ]; then
  echo "$cask is at $current, newer than $version: left as it is"
  exit 0
fi

edited="$(mktemp)"
trap 'rm -f "$edited"' EXIT
sed -E \
  -e "s/^([[:space:]]*version )\"[^\"]*\"\$/\\1\"$version\"/" \
  -e "s/^([[:space:]]*sha256 )\"[^\"]*\"\$/\\1\"$sha\"/" \
  "$cask" > "$edited"
cat "$edited" > "$cask"
echo "$cask: $current -> $version"
