#!/usr/bin/env bash
# Follow release.yml dispatches until a release is building, finished or given up on. Used by
# .github/workflows/release-retry.yml (both of its jobs); docs/release.md describes the flow.
#
# Usage: release-follow.sh <sha> [<run-id>]
#   <run-id>  the Release run that just ended (the watcher): it is checked first, and retries follow.
#   no run-id the daily check: dispatch one release on the fallback image first, then follow it.
#
# Needs GH_TOKEN, GH_REPO. Optional: MAX_RETRIES (3), PAUSE_SECONDS (300), POLL_SECONDS (60),
# MAX_WAIT_MINUTES (150, the longest wait for one dispatched run: 15 queued + ~120 build + slack).
# Exit 0: done (released, a real failure, or main moved on or got a tag), nothing more to dispatch.
# Exit 1: the cap was reached or something broke; an ::error:: says which.
set -euo pipefail

SHA="${1:?usage: release-follow.sh <sha> [<run-id>]}"
RUN_ID="${2:-}"
MAX_RETRIES="${MAX_RETRIES:-3}"
PAUSE_SECONDS="${PAUSE_SECONDS:-300}"
POLL_SECONDS="${POLL_SECONDS:-60}"
MAX_WAIT_MINUTES="${MAX_WAIT_MINUTES:-150}"

attempts=() # run ids of the runs this job knows, for the final error

# True when run $1's macos job (its last attempt) was cancelled with no runner and GitHub's
# "not acquired" note: the one case worth a retry. Prints why not otherwise.
no_runner() {
  local job conclusion runner job_id
  job="$(gh api "repos/$GH_REPO/actions/runs/$1/jobs" \
    --jq '[.jobs[] | select(.name == "macos")] | last // empty')"
  if [[ -z "$job" ]]; then
    echo "Run $1 has no macos job; nothing to retry."
    return 1
  fi
  conclusion="$(jq -r '.conclusion' <<<"$job")"
  runner="$(jq -r '.runner_name // ""' <<<"$job")"
  if [[ "$conclusion" != "cancelled" || -n "$runner" ]]; then
    echo "The macos job of run $1 ended $conclusion on runner '${runner}'; only a job no runner picked up is retried."
    return 1
  fi
  job_id="$(jq -r '.id' <<<"$job")"
  if ! gh api "repos/$GH_REPO/check-runs/$job_id/annotations" --jq '.[].message' \
    | grep -q 'not acquired by Runner'; then
    echo "The macos job of run $1 was cancelled before a runner took it, but not for lack of one (a person or a newer run cancelled it); not retried."
    return 1
  fi
}

# True while $SHA is still main's head and has no v* tag.
still_head() {
  local head
  head="$(gh api "repos/$GH_REPO/commits/main" --jq '.sha')"
  if [[ "$head" != "$SHA" ]]; then
    echo "main is at $head now, past $SHA; the newer commit's run releases."
    return 1
  fi
  if gh api "repos/$GH_REPO/git/matching-refs/tags/v" --jq '.[].object.sha' | grep -Fxq "$SHA"; then
    echo "$SHA already has a v* tag; nothing to retry."
    return 1
  fi
}

# dispatch <image> <attempt>: start release.yml on main (attempt 0: a plain run, not a retry), find
# the run it created, wait for it to complete, and set `followed` to its id. Returns 0 when it ended
# and 1 when it did not (not found, or still going after MAX_WAIT_MINUTES).
dispatch() {
  local image="$1" attempt="$2" started id="" polls
  started="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  if (( attempt > 0 )); then
    gh workflow run release.yml --ref main -f runner="$image" -f retry_of="$SHA" -f attempt="$attempt"
    echo "::notice::Dispatched Release retry $attempt ($image) for $SHA."
  else
    gh workflow run release.yml --ref main -f runner="$image"
    echo "::notice::Dispatched a release on $image for $SHA."
  fi
  # The run: the newest workflow_dispatch run on this commit created after the dispatch (for a
  # retry, also named for its attempt, so a by-hand run in the same minute is not taken for it; a
  # build-only run is never it).
  for _ in $(seq 1 30); do
    id="$(gh run list --workflow release.yml --event workflow_dispatch --commit "$SHA" \
      --limit 20 --json databaseId,displayTitle,createdAt \
      --jq "[.[] | select(.createdAt >= \"$started\")
             | select(.displayTitle | startswith(\"Release build-only \") | not)
             | select($attempt == 0 or (.displayTitle | startswith(\"Release retry $attempt \")))]
            | sort_by(.createdAt) | last | .databaseId // empty")"
    [[ -n "$id" ]] && break
    sleep 10
  done
  if [[ -z "$id" ]]; then
    echo "::error::Could not find the run started by the dispatch for $SHA (attempt $attempt, $image). Runs so far: ${attempts[*]:-none}."
    return 1
  fi
  followed="$id"
  attempts+=("$id")
  echo "Following run $id until it completes."
  polls=$((MAX_WAIT_MINUTES * 60 / POLL_SECONDS))
  for _ in $(seq 1 "$polls"); do
    if [[ "$(gh run view "$id" --json status --jq .status)" == "completed" ]]; then
      return 0
    fi
    sleep "$POLL_SECONDS"
  done
  echo "::error::Run $id for $SHA did not complete within $MAX_WAIT_MINUTES minutes; not following it further. Runs: ${attempts[*]}."
  return 1
}

# judge <run-id>: 0 when the run ended in a way that needs no retry (logs which), 10 to retry.
judge() {
  local conclusion
  conclusion="$(gh run view "$1" --json conclusion --jq .conclusion)"
  if [[ "$conclusion" == "success" ]]; then
    echo "Run $1 succeeded; $SHA is released."
    return 0
  fi
  if no_runner "$1"; then
    echo "No runner picked up run $1."
    return 10
  fi
  echo "Run $1 ended $conclusion with a runner (or by hand); not a capacity problem, so no more retries."
  return 0
}

followed=""
made=0
if [[ -n "$RUN_ID" ]]; then
  attempts+=("$RUN_ID")
  no_runner "$RUN_ID" || exit 0
  still_head || exit 0
else
  # The daily check: the first release is a plain dispatch on the fallback image.
  dispatch macos-15 0 || exit 1
  rc=0
  judge "$followed" || rc=$?
  (( rc == 10 )) || exit 0
fi

# Count the retries already made for this commit from their run names (release.yml's run-name), so
# a push run's watcher and the daily check agree on how many are left.
made="$(gh run list --workflow release.yml --event workflow_dispatch --commit "$SHA" \
  --limit 50 --json displayTitle --jq '[.[] | select(.displayTitle | startswith("Release retry "))] | length')"
attempt=$((made + 1))
while (( attempt <= MAX_RETRIES )); do
  if (( attempt % 2 == 1 )); then image=macos-15; else image=macos-26; fi
  echo "No runner picked up the last run; retry $attempt of $MAX_RETRIES on $image in $PAUSE_SECONDS s."
  sleep "$PAUSE_SECONDS"
  # Check again after the pause: a merge during it makes this retry stale.
  still_head || exit 0
  dispatch "$image" "$attempt" || exit 1
  rc=0
  judge "$followed" || rc=$?
  (( rc == 10 )) || exit 0
  attempt=$((attempt + 1))
done
echo "::error::No macOS runner picked up the release of $SHA after $MAX_RETRIES retries. Runs: ${attempts[*]}. Start one by hand: gh workflow run release.yml --ref main -f runner=macos-15"
exit 1
