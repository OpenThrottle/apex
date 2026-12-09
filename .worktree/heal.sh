#!/bin/sh
# Heal an already-provisioned apex worktree (ot-worktree hook). Reruns the skill
# sync, which is idempotent and quick, so a worktree made before
# .worktree/provision.sh existed, or before a skill was added or renamed, gets
# its links. Then sweeps dead build units from this worktree's target/
# (`cargo xtask sweep`), as a passing `cargo xtask ci` also does. A failure here
# is logged and ignored by heal.
set -eu
cd "${OPENTHROTTLE_WORKTREE_PATH:-.}"

bash skills/ot-skill-sync/scripts/sync.sh >&2
cargo xtask sweep >&2 || echo 'sweep failed; continuing' >&2
