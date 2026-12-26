#!/usr/bin/env bash
# Delete a ref's build cache entries that a newer one replaced (docs/release.md, "The build cache").
#
#   prune-build-cache.sh <ref> <key prefix> <key to keep>
#
# Deletes nothing unless the entry to keep is listed: saving a cache fails with only a warning, and
# the older entry is then still the one to restore. Needs gh with `actions: write` (GH_TOKEN, GH_REPO).
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: prune-build-cache.sh <ref> <key prefix> <key to keep>" >&2
  exit 2
fi
ref="$1" prefix="$2" keep="$3"

entries=""
listed() { awk -v keep="$keep" '$2 == keep { found = 1 } END { exit !found }' <<<"$entries"; }
for wait in 0 5 15; do # a new entry can take a moment to be listed
  sleep "$wait"
  entries="$(gh cache list --ref "$ref" --key "$prefix" --limit 100 --json id,key --jq '.[] | "\(.id) \(.key)"')"
  if listed; then break; fi
done
if ! listed; then
  echo "::warning::$keep is not in the cache list for $ref; keeping the older entries."
  exit 0
fi
while read -r id key; do
  if [ "$key" = "$keep" ]; then continue; fi
  echo "deleting $key ($id)"
  gh cache delete "$id" || echo "::warning::could not delete $key ($id)"
done <<<"$entries"
