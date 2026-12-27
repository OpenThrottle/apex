#!/usr/bin/env bash
# Follow release.yml dispatches until a release is building, finished or given up on. Used by
# .github/workflows/release-retry.yml (both of its jobs); docs/release.md describes the flow.
#
# Usage: release-follow.sh <sha> [<run-id>]
#   <run-id>  the Release run that just ended (the watcher): it is checked first, and retries follow.
#   no run-id the daily check: dispatch one release on the fallback image first, then follow it.
#
# Needs GH_TOKEN, GH_REPO. Optional: RUN_TITLE (the ended run's name: a `Release build-only …` run is
# skipped, logged),  MAX_RETRIES (3), PAUSE_SECONDS (300), POLL_SECONDS (60),
# MAX_WAIT_MINUTES (280, the longest wait for one dispatched run: 15 queued + 240 Intel build + publish).
# Exit 0: done (released, a real failure, or main moved on or got a tag), nothing more to dispatch.
# Exit 1: the cap was reached or something broke; an ::error:: says which.
set -euo pipefail

SHA="${1:?usage: release-follow.sh <sha> [<run-id>]}"
RUN_ID="${2:-}"
RUN_TITLE="${RUN_TITLE:-}"
MAX_RETRIES="${MAX_RETRIES:-3}"
PAUSE_SECONDS="${PAUSE_SECONDS:-300}"
POLL_SECONDS="${POLL_SECONDS:-60}"
MAX_WAIT_MINUTES="${MAX_WAIT_MINUTES:-280}"

attempts=() # run ids of the runs this job knows, for the final error

# True when a desktop job of run $1 (its last attempt) was cancelled with no runner and GitHub's "not
# acquired" note, and no other one failed: the one case worth a retry. There is a job per architecture
# and either can go without a runner; one that succeeded says nothing. Prints why not otherwise.
no_runner() {
  local jobs name conclusion runner job_id lost=""
  jobs="$(gh api "repos/$GH_REPO/actions/runs/$1/jobs" \
    --jq '.jobs[] | select(.name | startswith("desktop (")) | [.id, .conclusion, .runner_name // "", .name] | join("|")')"
  if [[ -z "$jobs" ]]; then
    echo "Run $1 has no desktop job; nothing to retry."
    return 1
  fi
  while IFS='|' read -r job_id conclusion runner name; do
    if [[ "$conclusion" == "success" ]]; then continue; fi
    if [[ "$conclusion" != "cancelled" || -n "$runner" ]]; then
      echo "$name of run $1 ended $conclusion on runner '${runner}'; only a job no runner picked up is retried."
      return 1
    fi
    if ! gh api "repos/$GH_REPO/check-runs/$job_id/annotations" --jq '.[].message' </dev/null \
      | grep -q 'not acquired by Runner'; then
      echo "$name of run $1 was cancelled before a runner took it, but not for lack of one (a person or a newer run cancelled it); not retried."
      return 1
    fi
    lost="$name"
  done <<<"$jobs"
  if [[ -z "$lost" ]]; then
    echo "Every desktop job of run $1 succeeded, so another job failed; only a job no runner picked up is retried."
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
  local image="$1" attempt="$2" started id="" polls prefix
  if (( attempt > 0 )); then prefix="Release retry $attempt "; else prefix="Release daily ("; fi
  started="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  if (( attempt > 0 )); then
    gh workflow run release.yml --ref main -f build_only=false -f runner="$image" -f retry_of="$SHA" -f attempt="$attempt"
    echo "::notice::Dispatched Release retry $attempt ($image) for $SHA."
  else
    # origin=daily names the run `Release daily (<image>)`, which only this dispatch makes.
    gh workflow run release.yml --ref main -f build_only=false -f runner="$image" -f origin=daily
    echo "::notice::Dispatched a release on $image for $SHA."
  fi
  # The run: the newest workflow_dispatch run on this commit created after the dispatch, named for
  # this dispatch (`Release retry <n> ` for a retry, `Release daily (` for the daily check), so a
  # by-hand run in the same minute is not taken for it.
  for _ in $(seq 1 30); do
    id="$(gh run list --workflow release.yml --event workflow_dispatch --commit "$SHA" \
      --limit 20 --json databaseId,displayTitle,createdAt \
      --jq "[.[] | select(.createdAt >= \"$started\")
             | select(.displayTitle | startswith(\"$prefix\"))]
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
  # POLL_SECONDS=0 (the tests) must not divide by zero: count one poll per second then.
  polls=$((MAX_WAIT_MINUTES * 60 / (POLL_SECONDS > 0 ? POLL_SECONDS : 1)))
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
if [[ "$RUN_TITLE" == "Release build-only "* ]]; then
  echo "Run ${RUN_ID:-?} is a build-only run ($RUN_TITLE): it publishes nothing, so nothing is lost when it gets no runner. Not retried."
  exit 0
fi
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

# retry_state: set `made` (the retries already made for this commit, counted from their run names:
# release.yml's run-name, so every watcher and the daily check agree on how many are left) and `busy`
# (how many retry or daily runs for it are queued or running, started by another watcher).
retry_state() {
  local runs
  runs="$(gh run list --workflow release.yml --event workflow_dispatch --commit "$SHA" \
    --limit 50 --json displayTitle,status)"
  made="$(jq '[.[] | select(.displayTitle | startswith("Release retry "))] | length' <<<"$runs")"
  busy="$(jq '[.[] | select(.displayTitle | startswith("Release retry ") or startswith("Release daily ("))
                   | select(.status == "queued" or .status == "in_progress" or .status == "waiting"
                            or .status == "pending" or .status == "requested")] | length' <<<"$runs")"
}

# Each watcher has a concurrency group of its own (release-retry.yml), so none is ever dropped for
# another's sake; this check is what keeps two of them from dispatching one attempt twice.
retry_state
while (( made + 1 <= MAX_RETRIES )); do
  echo "No runner picked up the last run; retry $((made + 1)) of $MAX_RETRIES in $PAUSE_SECONDS s."
  sleep "$PAUSE_SECONDS"
  # Check again after the pause: a merge during it makes this retry stale, and another watcher
  # may have dispatched meanwhile (its run is queued or running, and counts in `made`).
  still_head || exit 0
  retry_state
  if (( busy > 0 )); then
    echo "Another retry or daily run for $SHA is queued or running; its watcher follows it, so this one stops."
    exit 0
  fi
  attempt=$((made + 1))
  (( attempt <= MAX_RETRIES )) || break
  if (( attempt % 2 == 1 )); then image=macos-15; else image=macos-26; fi
  dispatch "$image" "$attempt" || exit 1
  rc=0
  judge "$followed" || rc=$?
  (( rc == 10 )) || exit 0
  made=$((made + 1))
done
echo "::error::No macOS runner picked up the release of $SHA after $MAX_RETRIES retries. Runs: ${attempts[*]}. Start one by hand: gh workflow run release.yml --ref main -f build_only=false -f runner=macos-15"
exit 1
