#!/usr/bin/env sh
#
# The `setup` and `teardown` command lists of <worktree>/.openthrottle/worktree.json,
# the file otd reads too (crates/git/src/custom_worktree.rs); the two must agree on
# its shape. See ../references/contract.md.
#
# Sourced, never executed. Requires log() from common.sh and ot_export_hook_env
# from provision.sh.

OT_WORKTREE_JSON=".openthrottle/worktree.json"

# Reads list $name out of the slurped file: {"commands": [...], "seconds": n}.
# shellcheck disable=SC2016 # $name and friends are jq's, not the shell's
_OT_LIST_FILTER='
  if length != 1 or (.[0] | type) != "object" then error("the file must be a JSON object") else .[0] end
  | .[$name]
  | if . == null then {}
    elif type != "object" then error("\"\($name)\" must be an object")
    else . end
  | (if .commands == null then [] else .commands end) as $commands
  | .timeoutMinutes as $minutes
  | if ($commands | type) != "array" or any($commands[]; type != "string")
    then error("\"\($name).commands\" must be an array of strings")
    elif $minutes != null
      and (($minutes | type) != "number" or $minutes < 1 or $minutes != ($minutes | floor))
    then error("\"\($name).timeoutMinutes\" must be a whole number of at least 1")
    else {
      commands: [$commands[] | select(test("[^[:space:]]"))],
      seconds: (($minutes // 10) * 60)
    } end
'

# Run the list $1 (setup | teardown) of the worktree $2, with $3 as the primary
# checkout. Each command gets the list's timeout; the first failure stops it.
#
# Returns 0 when every command succeeded; 1 when one failed, or when the file
# cannot be understood (bad JSON, a bad block, no jq): a list is never skipped
# silently; 3 when there is no such list, so the caller may fall back to a hook.
ot_run_list() {
  _rl_kind="$1"
  _rl_wt="$2"
  _rl_src="$3"
  _rl_file="$_rl_wt/$OT_WORKTREE_JSON"

  [ -e "$_rl_file" ] || return 3

  if ! command -v jq >/dev/null 2>&1; then
    # Without jq, a file that never names the list (only `create`, say) is still
    # safe to pass over.
    grep -q "\"$_rl_kind\"" "$_rl_file" 2>/dev/null || return 3
    log "🔴 $_rl_file has a \"$_rl_kind\" list, but jq is not installed to read it."
    log "    install jq (e.g. \`brew install jq\`) and retry."
    return 1
  fi

  if ! _rl_list="$(jq -c -s --arg name "$_rl_kind" "$_OT_LIST_FILTER" "$_rl_file" 2>&1)"; then
    log "🔴 cannot read \"$_rl_kind\" from $_rl_file:"
    log "    $_rl_list"
    return 1
  fi

  _rl_count="$(printf '%s' "$_rl_list" | jq '.commands | length')" || return 1
  [ "$_rl_count" -gt 0 ] || return 3
  _rl_seconds="$(printf '%s' "$_rl_list" | jq '.seconds')" || return 1

  _rl_index=0
  while [ "$_rl_index" -lt "$_rl_count" ]; do
    _rl_command="$(printf '%s' "$_rl_list" | jq -r ".commands[$_rl_index]")" || return 1
    log "    $_rl_kind: $_rl_command"

    _rl_status=0
    (
      cd "$_rl_wt" || exit 1
      ot_export_hook_env "$_rl_wt" "$_rl_src"
      exec bash "$OPENTHROTTLE_WORKTREE_SCRIPT_DIR/run-command.sh" "$_rl_seconds" "$_rl_command"
    ) || _rl_status=$?

    if [ "$_rl_status" != "0" ]; then
      if [ "$_rl_status" = "124" ]; then
        log "🔴 $_rl_kind command timed out after $_rl_seconds seconds: $_rl_command"
      else
        log "🔴 $_rl_kind command exited with $_rl_status: $_rl_command"
      fi
      return 1
    fi
    _rl_index=$((_rl_index + 1))
  done

  return 0
}
