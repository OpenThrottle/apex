#!/bin/sh
# Seed a new apex worktree's target/ with a copy-on-write clone of the primary
# checkout's, so its first build reuses the third-party crates and compiles only
# the workspace (OT plan 01a25cdf: a one-crate `cargo xtask validate-task` took
# 7 min 09 s in a fresh worktree and 4 min 55 s in a seeded one).
#
# macOS only: `cp -c` clones on APFS, in seconds and without using disk until the
# two diverge. Never fatal and never over an existing target/: anything missing
# means the worktree builds from scratch, as it always did. OT_SEED_TARGET=0
# turns it off. Units the clone brings that this checkout cannot reuse are
# removed by `cargo xtask sweep`.
set -u

[ "${OT_SEED_TARGET:-1}" != 0 ] || exit 0
[ "$(uname -s)" = Darwin ] || exit 0

worktree="${OPENTHROTTLE_WORKTREE_PATH:-$PWD}"
source="${OPENTHROTTLE_SOURCE_REPO:-}"
if [ -z "$source" ]; then
  # The first entry of the list is the primary checkout.
  source="$(git -C "$worktree" worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p')"
fi

[ -n "$source" ] || exit 0
[ "$source" != "$worktree" ] || exit 0
[ -d "$source/target" ] || exit 0
# The commit-msg hook builds xtask, so a target/ can already be here: leave it.
[ ! -e "$worktree/target" ] || exit 0

if cp -c -R -p "$source/target" "$worktree/target" 2>/dev/null; then
  echo "seeded target/ from $source/target" >&2
else
  # Only what this script just made: target/ did not exist a moment ago.
  rm -rf "$worktree/target"
  echo 'could not seed target/; the worktree builds from scratch' >&2
fi
exit 0
