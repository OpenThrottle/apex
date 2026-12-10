#!/bin/sh
# Provision a new apex worktree (ot-worktree hook; contract in the skill's
# references/contract.md). cwd is the worktree; stdout already goes to stderr.
#
# The skill links in .agents/skills/ and .claude/skills/ are gitignored, so a
# fresh worktree has none, and `cargo xtask ci` fails its skill-layout check
# until they exist. Git hooks need nothing here: `core.hooksPath`, set once per
# clone by `cargo xtask install-hooks`, is shared config every worktree reads.
#
# Then .worktree/seed-target.sh gives the worktree a copy-on-write clone of the
# primary checkout's target/, so its first build compiles the workspace only.
set -eu
cd "${OPENTHROTTLE_WORKTREE_PATH:-.}"

bash skills/ot-skill-sync/scripts/sync.sh >&2

# Start warm: clone the primary checkout's target/ (macOS; never fatal).
sh .worktree/seed-target.sh >&2 || true
