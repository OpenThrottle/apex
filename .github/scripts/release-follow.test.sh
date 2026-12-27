#!/usr/bin/env bash
# Tests for release-follow.sh against a fake `gh` that replays scripted answers. No network, no
# real dispatch, and `sleep` is a no-op. Needs bash, jq and coreutils. Run by `cargo xtask ci`
# (see xtask/src/validate_task.rs); run by hand: bash .github/scripts/release-follow.test.sh
#
# A scenario is a directory of scripted answers (one JSON document per line; call n gets line n,
# the last line once they run out):
#   head                 gh api repos/R/commits/main                 {"sha": ...}
#   tags                 gh api repos/R/git/matching-refs/tags/v     [{"object":{"sha":...}}]
#   jobs-<run>           gh api repos/R/actions/runs/<run>/jobs      {"jobs":[...]}
#   annotations-<job>    gh api repos/R/check-runs/<job>/annotations [{"message":...}]
#   view-<run>           gh run view <run> --json ...                {"status":..., "conclusion":...}
#   list-count           gh run list --json displayTitle             the retries already made
#   list-find-<k>        gh run list --json databaseId,...           what the k-th dispatch's lookup sees
# The fake applies the script's own --jq filter to the answer. A call with no script fails loudly.
# It logs each call to `calls` and each dispatch's inputs to `dispatches`.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/release-follow.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin"

cat >"$TMP/bin/sleep" <<'SH'
#!/bin/sh
exit 0
SH

cat >"$TMP/bin/gh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
D="$FAKE_DIR"
echo "$*" >>"$D/calls"
next_doc() {
  local f="$D/$1" n=0 total
  [[ -f "$f" ]] || { echo "fake gh: nothing scripted for $1 (gh $*)" >&2; exit 1; }
  [[ -f "$f.n" ]] && n="$(cat "$f.n")"
  n=$((n + 1))
  echo "$n" >"$f.n"
  total="$(wc -l <"$f")"
  (( n > total )) && n="$total"
  sed -n "${n}p" "$f"
}
jqf="." json=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
  case "${args[i]}" in
    --jq) jqf="${args[i + 1]}" ;;
    --json) json="${args[i + 1]}" ;;
  esac
done
dispatched() { [[ -f "$D/dispatches" ]] && wc -l <"$D/dispatches" | tr -d ' ' || echo 0; }
case "$1 $2" in
  "api repos/"*)
    case "$2" in
      */commits/main) key=head ;;
      */git/matching-refs/tags/v) key=tags ;;
      */actions/runs/*/jobs) key="jobs-$(basename "$(dirname "$2")")" ;;
      */check-runs/*/annotations) key="annotations-$(basename "$(dirname "$2")")" ;;
      *) echo "fake gh: unknown api $2" >&2; exit 1 ;;
    esac
    next_doc "$key" | jq -r "$jqf" ;;
  "run list")
    if [[ "$json" == *databaseId* ]]; then key="list-find-$(dispatched)"; else key=list-count; fi
    next_doc "$key" | jq -r "$jqf" ;;
  "run view") next_doc "view-$3" | jq -r "$jqf" ;;
  "workflow run")
    runner="" retry_of="" attempt="" origin=""
    for ((i = 0; i < ${#args[@]}; i++)); do
      if [[ "${args[i]}" == -f ]]; then
        case "${args[i + 1]}" in
          runner=*) runner="${args[i + 1]#runner=}" ;;
          retry_of=*) retry_of="${args[i + 1]#retry_of=}" ;;
          attempt=*) attempt="${args[i + 1]#attempt=}" ;;
          origin=*) origin="${args[i + 1]#origin=}" ;;
        esac
      fi
    done
    echo "$runner/${attempt:-0}${retry_of:+ retry_of=$retry_of}${origin:+ origin=$origin}" >>"$D/dispatches" ;;
  *) echo "fake gh: unknown call $*" >&2; exit 1 ;;
esac
SH
chmod +x "$TMP/bin/gh" "$TMP/bin/sleep"

SHA=abc123
LATER="2999-01-01T00:00:00Z" # after any dispatch the script makes
failures=0
checks=0

# --- scenario helpers ---------------------------------------------------------------------------

scenario() { # scenario <name>: a fresh dir with main at $SHA and no tags
  NAME="$1"
  D="$TMP/$1"
  mkdir -p "$D"
  put head '{"sha":"'"$SHA"'"}'
  put tags '[]'
  put list-count '[]'
}
reset() { rm -f "$D/$1" "$D/$1.n"; } # reset <file>: drop its default answers
put() { printf '%s\n' "$2" >>"$D/$1"; } # put <file> <doc>: append one answer

# A run whose desktop job was cancelled with no runner and GitHub's note. $2: its job id.
no_runner_run() {
  put "view-$1" '{"status":"completed","conclusion":"cancelled"}'
  put "jobs-$1" '{"jobs":[{"id":'"$2"',"name":"other","conclusion":"success","runner_name":"x"},{"id":'"$2"',"name":"desktop (macos-arm64)","conclusion":"cancelled","runner_name":null}]}'
  put "annotations-$2" '[{"message":"The job was not acquired by Runner of type hosted even after multiple attempts"}]'
}
# A run whose desktop job ended $2 on a runner.
ran_run() {
  put "view-$1" '{"status":"completed","conclusion":"'"$2"'"}'
  put "jobs-$1" '{"jobs":[{"id":'"$1"'9,"name":"desktop (macos-arm64)","conclusion":"'"$2"'","runner_name":"GitHub Actions 7"}]}'
}
# The lookup after dispatch k finds run $2 titled $3, created $4 (default: after the dispatch).
found() { put "list-find-$1" '[{"databaseId":'"$2"',"displayTitle":"'"$3"'","createdAt":"'"${4:-$LATER}"'"}]'; }

run() { # run <script args...>: run the script (extra env in $ENVX); sets OUT and RC
  RC=0
  OUT="$(cd "$D" && env PATH="$TMP/bin:$PATH" FAKE_DIR="$D" GH_TOKEN=x GH_REPO=o/r \
    PAUSE_SECONDS=0 POLL_SECONDS=0 RUN_TITLE="${TITLE:-}" ${ENVX:-} bash "$SCRIPT" "$@" 2>&1 </dev/null)" || RC=$?
}

fail() { echo "FAIL [$NAME]: $1"; failures=$((failures + 1)); echo "$OUT" | tail -15 | sed 's/^/    /'; }
expect_rc() { checks=$((checks + 1)); [[ "$RC" == "$1" ]] || fail "exit $RC, wanted $1"; }
expect_out() { checks=$((checks + 1)); grep -qF -- "$1" <<<"$OUT" || fail "output lacks: $1"; }
expect_dispatches() { # expect_dispatches [<runner>/<attempt>...]: exactly these, in order
  checks=$((checks + 1))
  local got want
  got="$( (sed -e 's/ retry_of=.*//' -e 's/ origin=.*//' "$D/dispatches" 2>/dev/null || true) | tr '\n' ' ')"
  want="$*"
  [[ "$got" == "${want:+$want }" ]] || fail "dispatches '$got', wanted '$want'"
}
expect_retry_of() { # every dispatch names $SHA as retry_of
  checks=$((checks + 1))
  ! grep -v "retry_of=$SHA" "$D/dispatches" >/dev/null || fail "a dispatch lacks retry_of=$SHA"
}

# --- scenarios ----------------------------------------------------------------------------------

# 1. Three unacquired retries: the cap, red, with the SHA and all four run ids.
scenario cap
no_runner_run 100 1000
for k in 1 2 3; do
  found "$k" "20$k" "Release retry $k (x) $SHA"
  no_runner_run "20$k" "200$k"
done
# The count of retries made grows as each is dispatched (the initial look, then one after each pause).
reset list-count
put list-count '[]'
put list-count '[]'
put list-count '[{"displayTitle":"Release retry 1 (macos-15) '"$SHA"'","status":"completed"}]'
put list-count '[{"displayTitle":"Release retry 2 (macos-26) '"$SHA"'","status":"completed"},{"displayTitle":"Release retry 1 (macos-15) '"$SHA"'","status":"completed"}]'
run "$SHA" 100
expect_rc 1
expect_dispatches macos-15/1 macos-26/2 macos-15/3
expect_retry_of
expect_out "::error::No macOS runner picked up the release of $SHA after 3 retries. Runs: 100 201 202 203."

# 2. Retry 1 gets a runner and succeeds.
scenario retry-succeeds
no_runner_run 100 1000
found 1 201 "Release retry 1 (macos-15) $SHA"
ran_run 201 success
run "$SHA" 100
expect_rc 0
expect_dispatches macos-15/1
expect_out "::notice::Dispatched Release retry 1 (macos-15) for $SHA."
expect_out "Run 201 succeeded"

# 3. Retry 1 fails with a runner: a real failure, no more retries.
scenario retry-fails
no_runner_run 100 1000
found 1 201 "Release retry 1 (macos-15) $SHA"
ran_run 201 failure
run "$SHA" 100
expect_rc 0
expect_dispatches macos-15/1
expect_out "not a capacity problem"

# 4. Main moves on during the pause.
scenario main-moves
no_runner_run 100 1000
reset head
put head '{"sha":"'"$SHA"'"}'
put head '{"sha":"def456"}'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "main is at def456 now, past $SHA"

# 5. The SHA has a v* tag (at the first check, and appearing during the pause).
scenario tagged
no_runner_run 100 1000
put tags '[{"object":{"sha":"other"}},{"object":{"sha":"'"$SHA"'"}}]'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "already has a v* tag"
scenario tagged-in-pause
no_runner_run 100 1000
reset tags
put tags '[]'
put tags '[{"object":{"sha":"'"$SHA"'"}}]'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "already has a v* tag"

# 6. The trigger's desktop job had a runner, was cancelled by a person, or has no desktop job.
scenario trigger-had-runner
ran_run 100 failure
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "only a job no runner picked up is retried"
scenario trigger-cancelled-with-runner
put view-100 '{"status":"completed","conclusion":"cancelled"}'
put jobs-100 '{"jobs":[{"id":5,"name":"desktop (macos-arm64)","conclusion":"cancelled","runner_name":"GitHub Actions 7"}]}'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "only a job no runner picked up is retried"
scenario trigger-cancelled-by-hand
put jobs-100 '{"jobs":[{"id":5,"name":"desktop (macos-arm64)","conclusion":"cancelled","runner_name":null}]}'
put annotations-5 '[{"message":"The operation was canceled."}]'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "not for lack of one"
scenario trigger-no-desktop-job
put jobs-100 '{"jobs":[{"id":5,"name":"version","conclusion":"failure","runner_name":"x"}]}'
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "has no desktop job"

# 6b. One architecture got no runner while the other succeeded (in either order), failed, or both
# succeeded and a later job failed.
two_jobs() { # two_jobs <run> <first job> <second job>: each `<id> <conclusion> <runner or empty>`
  local id conclusion runner docs=()
  for job in "$2" "$3"; do
    IFS=' ' read -r id conclusion runner <<<"$job"
    docs+=('{"id":'"$id"',"name":"desktop (job-'"$id"')","conclusion":"'"$conclusion"'","runner_name":"'"$runner"'"}')
  done
  put "view-$1" '{"status":"completed","conclusion":"failure"}'
  put "jobs-$1" '{"jobs":['"${docs[0]},${docs[1]}"']}'
}
NOT_ACQUIRED='[{"message":"The job was not acquired by Runner of type hosted even after multiple attempts"}]'
for order in first last; do
  scenario "one-arch-no-runner-$order"
  if [[ "$order" == first ]]; then two_jobs 100 "7 cancelled" "8 success R1"; else two_jobs 100 "8 success R1" "7 cancelled"; fi
  put annotations-7 "$NOT_ACQUIRED"
  found 1 201 "Release retry 1 (macos-15) $SHA"
  ran_run 201 success
  run "$SHA" 100
  expect_rc 0
  expect_dispatches macos-15/1
done
scenario one-arch-no-runner-other-failed
two_jobs 100 "7 cancelled" "8 failure R1"
put annotations-7 "$NOT_ACQUIRED"
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "only a job no runner picked up is retried"
scenario both-archs-built-publish-failed
two_jobs 100 "7 success R1" "8 success R2"
run "$SHA" 100
expect_rc 0
expect_dispatches
expect_out "Every desktop job of run 100 succeeded"

# 7. Retries 1 and 2 already made: only attempt 3.
scenario earlier-retries
no_runner_run 100 1000
reset list-count
put list-count '[{"displayTitle":"Release retry 2 (macos-26) '"$SHA"'"},{"displayTitle":"Release retry 1 (macos-15) '"$SHA"'"},{"displayTitle":"Release build-only x"},{"displayTitle":"Release daily (macos-15)"},{"displayTitle":"Release (macos-26)"}]'
found 1 203 "Release retry 3 (macos-15) $SHA"
ran_run 203 success
run "$SHA" 100
expect_rc 0
expect_dispatches macos-15/3

# 8. Daily check: macos-15 as attempt 0 (a plain dispatch), followed.
scenario daily-succeeds
found 1 301 "Release daily (macos-15) $SHA"
ran_run 301 success
run "$SHA"
expect_rc 0
expect_dispatches macos-15/0
checks=$((checks + 1))
! grep -q retry_of "$D/dispatches" || fail "the daily dispatch named retry_of"
expect_out "Dispatched a release on macos-15 for $SHA"
expect_out "Following run 301"
scenario daily-no-runner
found 1 301 "Release daily (macos-15) $SHA"
no_runner_run 301 3010
found 2 302 "Release retry 1 (macos-15) $SHA"
ran_run 302 success
run "$SHA"
expect_rc 0
expect_dispatches macos-15/0 macos-15/1
expect_out "Run 302 succeeded"
scenario daily-ran-and-failed
found 1 301 "Release daily (macos-15) $SHA"
ran_run 301 failure
run "$SHA"
expect_rc 0
expect_dispatches macos-15/0
expect_out "not a capacity problem"

# 9. The dispatched run never appears.
scenario never-appears
no_runner_run 100 1000
put list-find-1 '[]'
run "$SHA" 100
expect_rc 1
expect_dispatches macos-15/1
expect_out "::error::Could not find the run started by the dispatch for $SHA (attempt 1, macos-15). Runs so far: 100."

# 10. The dispatched run is still going after MAX_WAIT_MINUTES.
scenario wait-limit
no_runner_run 100 1000
found 1 201 "Release retry 1 (macos-15) $SHA"
put view-201 '{"status":"in_progress","conclusion":null}'
ENVX="MAX_WAIT_MINUTES=1" run "$SHA" 100
ENVX=""
expect_rc 1
expect_dispatches macos-15/1
expect_out "::error::Run 201 for $SHA did not complete within 1 minutes; not following it further. Runs: 100 201."

# 11. A by-hand dispatch in the same window as the daily check's, created after it: the lookup
# matches the daily name only, so it follows its own run (401), not the by-hand one (402).
scenario daily-by-hand-race
put list-find-1 '[{"databaseId":402,"displayTitle":"Release (macos-26) '"$SHA"'","createdAt":"2999-01-01T00:00:05Z"},{"databaseId":401,"displayTitle":"Release daily (macos-15) '"$SHA"'","createdAt":"2999-01-01T00:00:01Z"},{"databaseId":400,"displayTitle":"Release build-only '"$SHA"'","createdAt":"2999-01-01T00:00:09Z"}]'
ran_run 401 success
run "$SHA"
expect_rc 0
expect_out "Following run 401 until it completes."
checks=$((checks + 1))
grep -qx "macos-15/0 origin=daily" "$D/dispatches" || fail "the daily dispatch lacks origin=daily"

# 13. Two no-runner runs on one SHA end together. Watcher A (run 100) has dispatched retry 1 (201,
# still running) when watcher B (run 101) wakes: B stops, with no second dispatch. Once 201 is done
# and also had no runner, B (which would be next) counts the retry and dispatches attempt 2 only.
scenario two-watchers-busy
no_runner_run 101 1010
reset list-count
put list-count '[{"displayTitle":"Release retry 1 (macos-15) '"$SHA"'","status":"in_progress"}]'
run "$SHA" 101
expect_rc 0
expect_dispatches
expect_out "Another retry or daily run for $SHA is queued or running"
scenario two-watchers-sequence
no_runner_run 101 1010
reset list-count
put list-count '[]'
put list-count '[{"displayTitle":"Release retry 1 (macos-15) '"$SHA"'","status":"completed"}]'
found 1 202 "Release retry 2 (macos-26) $SHA"
ran_run 202 success
run "$SHA" 101
expect_rc 0
expect_dispatches macos-26/2

# 12. A build-only run with no runner: nothing dispatched, and the log says why.
scenario build-only-skipped
no_runner_run 100 1000
TITLE="Release build-only main (macos-26)" run "$SHA" 100
TITLE=""
expect_rc 0
expect_dispatches
expect_out "is a build-only run"

echo "release-follow.test.sh: $checks checks, $failures failed"
(( failures == 0 ))
