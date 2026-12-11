#!/usr/bin/env sh
#
# Delegation to the repo's own setup and teardown.
#
# The skill knows how to make a worktree EXIST. Only the repo knows how to make
# it USABLE (dependencies, .env, ports, containers). Everything repo-specific
# lives in the repo's .openthrottle/worktree.json (worktree-json.sh) or, for
# repos not yet migrated, in hook scripts; see ../references/contract.md.
#
# Each action looks in the same order: the environment override, then
# worktree.json, then the old hooks.
#
# Sourced, never executed. Requires log() from common.sh.

# shellcheck source=skills/ot-worktree/scripts/worktree-json.sh
. "$OPENTHROTTLE_WORKTREE_SCRIPT_DIR/worktree-json.sh"

# Resolve a hook candidate to a runnable absolute path, or return 1.
# $1 = worktree, $2 = candidate (absolute, or relative to the worktree).
_ot_hook_path() {
  _hp_wt="$1"
  _hp_candidate="$2"
  [ -n "$_hp_candidate" ] || return 1
  case "$_hp_candidate" in
    /*) _hp_abs="$_hp_candidate" ;;
    *) _hp_abs="$_hp_wt/$_hp_candidate" ;;
  esac
  # A directory, a socket or an unreadable file is never something we exec.
  [ -f "$_hp_abs" ] && [ -r "$_hp_abs" ] || return 1
  printf '%s' "$_hp_abs"
}

# Export what a hook or a list command is told about the worktree $1, with $2 as
# the primary checkout. Call it in a subshell.
ot_export_hook_env() {
  OPENTHROTTLE_SOURCE_REPO="$2"
  OPENTHROTTLE_WORKTREE_PATH="$1"
  OPENTHROTTLE_WORKTREE_NAME="$(basename "$1")"
  OT_REPO_PATH="$2"
  OT_WORKTREE_PATH="$1"
  # Empty on a detached HEAD.
  OT_BRANCH="$(git -C "$1" symbolic-ref --quiet --short HEAD 2>/dev/null || true)"
  export OPENTHROTTLE_SOURCE_REPO OPENTHROTTLE_WORKTREE_PATH OPENTHROTTLE_WORKTREE_NAME
  export OT_REPO_PATH OT_WORKTREE_PATH OT_BRANCH
}

# Run a resolved hook with the contract's environment.
# $1 = kind (for logs), $2 = hook path, $3 = worktree, $4 = primary checkout.
_ot_run_hook() {
  _rh_kind="$1"
  _rh_hook="$2"
  _rh_wt="$3"
  _rh_src="$4"

  log "    $_rh_kind: $_rh_hook"

  # cwd = the worktree; stdin closed so any prompt takes its default instead of
  # hanging; stdout folded into stderr so create.sh's path-only stdout survives.
  # A non-executable hook is run through its interpreter rather than treated as
  # an error: node for JS/TS (Node 22.18+ strips types natively), sh otherwise.
  (
    cd "$_rh_wt" || exit 1
    ot_export_hook_env "$_rh_wt" "$_rh_src"
    if [ -x "$_rh_hook" ]; then
      "$_rh_hook" </dev/null >&2
    else
      case "$_rh_hook" in
        *.ts | *.mts | *.js | *.mjs) node "$_rh_hook" </dev/null >&2 ;;
        *) sh "$_rh_hook" </dev/null >&2 ;;
      esac
    fi
  )
}

# Put the Node that checkout $1 asks for (its .nvmrc / engines.node; $2, the
# primary checkout, supplies a .nvmrc the worktree lacks) first on PATH, and
# export it, so the provisioner and everything it spawns — `pnpm install` and
# its `preinstall` engine check, a `.ts` hook run by bare `node` — use it
# instead of whatever the caller's shell had (an agent's Bash tool gets nvm's
# default alias, not the repo's pin). See resolve-node.sh.
#
# No-op when the checkout declares no engines.node, when bash is missing, or
# when $OPENTHROTTLE_WORKTREE_NODE=0. Returns 1, after logging what was tried,
# when engines.node is declared and nothing installed satisfies it: provisioning
# on the wrong Node fails later and leaves a half-built tree.
ot_worktree_use_repo_node() {
  _un_checkout="$1"
  _un_primary="${2:-}"

  [ "${OPENTHROTTLE_WORKTREE_NODE:-1}" = "0" ] && return 0
  command -v bash >/dev/null 2>&1 || return 0

  _un_tab=$(printf '\t')
  if ! _un_line=$(bash "$OPENTHROTTLE_WORKTREE_SCRIPT_DIR/node-path.sh" "$_un_checkout" "$_un_primary"); then
    _un_rest=${_un_line#fail"$_un_tab"}
    log "🔴 no installed Node satisfies engines.node \"${_un_rest%%"$_un_tab"*}\" for $_un_checkout"
    log "    tried: ${_un_rest#*"$_un_tab"}"
    log "    install it (e.g. \`nvm install\` in the checkout), or set OT_NODE=/path/to/node"
    return 1
  fi

  case "$_un_line" in
    ok"$_un_tab"*)
      _un_rest=${_un_line#ok"$_un_tab"}
      _un_bin=${_un_rest%%"$_un_tab"*}
      case "$PATH" in
        "$_un_bin" | "$_un_bin":*) ;;
        *)
          PATH="$_un_bin${PATH:+:$PATH}"
          export PATH
          ;;
      esac
      log "    node:   ${_un_rest#*"$_un_tab"} ($_un_bin)"
      ;;
  esac

  return 0
}

# True (0) when provisioning has been switched off for this invocation.
_ot_setup_disabled() {
  [ "${OPENTHROTTLE_WORKTREE_SETUP:-1}" = "0" ] || [ "${CLAUDE_WORKTREE_SETUP:-1}" = "0" ]
}

# Provision the worktree at $1, with $2 as the primary checkout.
#
# Discovery, first hit wins, all optional:
#   1. $OPENTHROTTLE_WORKTREE_PROVISION
#   2. the `setup` list of .openthrottle/worktree.json
#   3. .worktree/provision.sh
#   4. scripts/setup_worktree.ts
#   5. scripts/setup_worktree.sh (branches that predate the .ts)
#
# Nothing to run is a valid outcome, not an error. A failure propagates — better
# to fail loudly than hand back a half-built tree.
provision_worktree() {
  _pw_wt="$1"
  _pw_src="$2"

  if _ot_setup_disabled; then
    log "⏭️  OPENTHROTTLE_WORKTREE_SETUP=0 — skipping provisioning"
    return 0
  fi

  ot_worktree_use_repo_node "$_pw_wt" "$_pw_src" || return 1

  if _pw_hook="$(_ot_hook_path "$_pw_wt" "${OPENTHROTTLE_WORKTREE_PROVISION:-}")"; then
    _ot_run_hook "provision" "$_pw_hook" "$_pw_wt" "$_pw_src"
    return $?
  fi

  _pw_status=0
  ot_run_list setup "$_pw_wt" "$_pw_src" || _pw_status=$?
  [ "$_pw_status" = "3" ] || return "$_pw_status"

  for _pw_candidate in \
    ".worktree/provision.sh" \
    "scripts/setup_worktree.ts" \
    "scripts/setup_worktree.sh"; do
    if _pw_hook="$(_ot_hook_path "$_pw_wt" "$_pw_candidate")"; then
      _ot_run_hook "provision" "$_pw_hook" "$_pw_wt" "$_pw_src"
      return $?
    fi
  done

  log "ℹ️  no setup list or repo provisioner found — worktree created but not provisioned"

  return 0
}

# Heal the already-provisioned worktree at $1, with $2 as the primary checkout.
# heal.sh runs this on every heal, so whatever it runs must be safe to repeat.
# Discovery, first hit wins, all optional:
#   1. $OPENTHROTTLE_WORKTREE_HEAL
#   2. the `setup` list of .openthrottle/worktree.json, run again
#   3. .worktree/heal.sh
#   4. scripts/heal_worktree.ts
# Nothing to run is a valid outcome. A failing `setup` list fails the heal, as it
# fails creation. A failing heal HOOK is NOT fatal: it is a backfill onto
# worktrees an older provisioner built, and must not wedge the dev loop.
heal_worktree_hook() {
  _hw_wt="$1"
  _hw_src="$2"

  if _ot_setup_disabled; then
    return 0
  fi

  # On no usable Node, still run (on the caller's) after the logged error.
  ot_worktree_use_repo_node "$_hw_wt" "$_hw_src" || true

  if _hw_hook="$(_ot_hook_path "$_hw_wt" "${OPENTHROTTLE_WORKTREE_HEAL:-}")"; then
    _ot_run_heal_hook "$_hw_hook" "$_hw_wt" "$_hw_src"
    return 0
  fi

  _hw_status=0
  ot_run_list setup "$_hw_wt" "$_hw_src" || _hw_status=$?
  [ "$_hw_status" = "3" ] || return "$_hw_status"

  for _hw_candidate in \
    ".worktree/heal.sh" \
    "scripts/heal_worktree.ts"; do
    if _hw_hook="$(_ot_hook_path "$_hw_wt" "$_hw_candidate")"; then
      _ot_run_heal_hook "$_hw_hook" "$_hw_wt" "$_hw_src"
      return 0
    fi
  done

  return 0
}

# $1 = hook path, $2 = worktree, $3 = primary checkout. Never fails.
_ot_run_heal_hook() {
  _ot_run_hook "heal" "$1" "$2" "$3" ||
    log "⚠️  heal hook failed ($1) — continuing"
}

# Tear the worktree at $1 down, with $2 as the primary checkout.
# Discovery, first hit wins, all optional:
#   1. $OPENTHROTTLE_WORKTREE_TEARDOWN
#   2. the `teardown` list of .openthrottle/worktree.json
#   3. .worktree/teardown.sh
# A teardown that fails ABORTS the removal — that is where a repo stops a
# container or releases a port lease, and removing anyway would leak it.
teardown_worktree() {
  _tw_wt="$1"
  _tw_src="$2"

  if _tw_hook="$(_ot_hook_path "$_tw_wt" "${OPENTHROTTLE_WORKTREE_TEARDOWN:-}")"; then
    _ot_run_hook "teardown" "$_tw_hook" "$_tw_wt" "$_tw_src"
    return $?
  fi

  _tw_status=0
  ot_run_list teardown "$_tw_wt" "$_tw_src" || _tw_status=$?
  [ "$_tw_status" = "3" ] || return "$_tw_status"

  if _tw_hook="$(_ot_hook_path "$_tw_wt" ".worktree/teardown.sh")"; then
    _ot_run_hook "teardown" "$_tw_hook" "$_tw_wt" "$_tw_src"
    return $?
  fi

  log "ℹ️  no teardown list or hook found — nothing to run before removal"
  return 0
}
