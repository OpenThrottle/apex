#!/usr/bin/env bash
#
# Run one command of a worktree.json list: `run-command.sh <seconds> <command>`.
#
# The command runs as `sh -c`, in the caller's cwd and environment, with stdin
# closed and stdout folded into stderr, in a process group of its own that is
# killed whole when the timeout passes or this script is interrupted. A script of
# its own because stock macOS has no `timeout`, and process groups need bash's
# job control.
#
# Exit status: the command's, or 124 when it timed out.

set -u

seconds="$1"
command="$2"

timed_out="$(mktemp "${TMPDIR:-/tmp}/ot-worktree-timeout.XXXXXX")" || exit 1

# Job control: each background job below leads its own process group.
set -m
sh -c "$command" </dev/null >&2 &
pid=$!
# The watchdog holds none of the caller's streams, so it can never keep a pipe open.
(
  sleep "$seconds"
  echo timeout >"$timed_out"
  kill -KILL -- "-$pid"
) </dev/null >/dev/null 2>&1 &
watchdog=$!
set +m

cleanup() {
  kill -KILL -- "-$watchdog" 2>/dev/null
  # Reaped here so bash does not report the kill on the caller's stderr.
  wait "$watchdog" 2>/dev/null
  rm -f "$timed_out"
}
trap 'kill -TERM -- "-$pid" 2>/dev/null; cleanup; exit 130' INT TERM HUP

wait "$pid" 2>/dev/null
status=$?
[ -s "$timed_out" ] && status=124
cleanup
exit "$status"
