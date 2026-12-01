#!/bin/sh
# Provision a new apex worktree (ot-worktree hook; contract in the skill's
# references/contract.md). cwd is the worktree; stdout already goes to stderr.
#
# The skill links in .agents/skills/ and .claude/skills/ are gitignored, so a
# fresh worktree has none, and `cargo xtask ci` fails its skill-layout check
# until they exist. Git hooks need nothing here: `core.hooksPath`, set once per
# clone by `cargo xtask install-hooks`, is shared config every worktree reads.
set -eu
cd "${OPENTHROTTLE_WORKTREE_PATH:-.}"

bash skills/ot-skill-sync/scripts/sync.sh >&2
