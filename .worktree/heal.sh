#!/bin/sh
# Heal an already-provisioned apex worktree (ot-worktree hook). Reruns the skill
# sync, which is idempotent and quick, so a worktree made before
# .worktree/provision.sh existed, or before a skill was added or renamed, gets
# its links. A failure here is logged and ignored by heal.
set -eu
cd "${OPENTHROTTLE_WORKTREE_PATH:-.}"

bash skills/ot-skill-sync/scripts/sync.sh >&2
