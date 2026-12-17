#!/bin/sh
# Seed a new apex worktree's target dir (target.noindex/, see .cargo/config.toml)
# with a copy-on-write clone of the primary checkout's, so its first build reuses
# the third-party crates and compiles only the workspace (OT plan 01a25cdf: a
# one-crate `cargo xtask validate-task` took 7 min 09 s in a fresh worktree and
# 4 min 55 s in a seeded one).
#
# macOS only: `cp -c` clones on APFS, in seconds and without using disk until the
# two diverge. Never fatal and never over an existing target dir: anything missing
# means the worktree builds from scratch, as it always did. OT_SEED_TARGET=0
# turns it off. Units the clone brings that this checkout cannot reuse are
# removed by `cargo xtask sweep`.
set -u

[ "${OT_SEED_TARGET:-1}" != 0 ] || exit 0
[ "$(uname -s)" = Darwin ] || exit 0

worktree="${OT_WORKTREE_PATH:-$PWD}"
source="${OT_REPO_PATH:-}"
if [ -z "$source" ]; then
  # The first entry of the list is the primary checkout.
  source="$(git -C "$worktree" worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p')"
fi

[ -n "$source" ] || exit 0
[ "$source" != "$worktree" ] || exit 0
# A primary checkout that has not built since the move still has only target/:
# its units are the same, so clone that one.
from="$source/target.noindex"
[ -d "$from" ] || from="$source/target"
[ -d "$from" ] || exit 0
# The commit-msg hook builds xtask, so a target dir can already be here: leave it.
[ ! -e "$worktree/target.noindex" ] || exit 0

if cp -c -R -p "$from" "$worktree/target.noindex" 2>/dev/null; then
  echo "seeded target.noindex/ from $from" >&2
else
  # Only what this script just made: target.noindex/ did not exist a moment ago.
  rm -rf "$worktree/target.noindex"
  echo 'could not seed target.noindex/; the worktree builds from scratch' >&2
fi
exit 0
