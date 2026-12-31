#!/bin/sh
# Seed a new apex worktree's target dir (target.noindex/, see .cargo/config.toml)
# with a copy-on-write clone of the primary checkout's, so its first build reuses
# the third-party crates and compiles only the workspace (OT plan 01a25cdf: a
# one-crate `cargo xtask validate-task` took 7 min 09 s in a fresh worktree and
# 4 min 55 s in a seeded one).
#
# macOS only: `cp -c` clones on APFS, in seconds and without using disk until the
# two diverge. It clones what a build at another path can reuse, the third-party
# units of the dev profile, and leaves out what cargo never reuses there or a new
# worktree seldom needs: the workspace crates' own units and their incremental
# state (cargo keys both by the worktree's path), linked binaries, and the
# release, iOS and packaging folders. Never fatal and never over an existing target dir: anything missing
# means the worktree builds from scratch, as it always did. OT_SEED_TARGET=0
# turns it off. Units the clone brings that this checkout cannot reuse are
# removed by `cargo xtask sweep`.
#
# On every OS, and whatever OT_SEED_TARGET says, it first looks after a worktree that was moved: a
# loop moves a finished one to reuse it, and cargo keeps binaries that have the old folder compiled
# in (`env!("CARGO_MANIFEST_DIR")`), so tests looked for their files there. Touching the sources that
# do it makes cargo build them again.
set -u

worktree="${OT_WORKTREE_PATH:-$PWD}"
# The folder the target dir was last set up for. One without it was built by cargo alone, or before
# this file was kept, so it may be from anywhere.
built_for="$worktree/target.noindex/.worktree-path"
if [ -d "$worktree/target.noindex" ] && [ "$(cat "$built_for" 2>/dev/null)" != "$worktree" ]; then
  if (
    cd "$worktree" &&
      git grep -lzE 'CARGO_MANIFEST_DIR|CARGO_BIN_EXE_' -- '*.rs' | xargs -0 touch -c
  ); then
    printf '%s\n' "$worktree" >"$built_for"
    echo 'target.noindex/ is from another folder: the sources that compile a path in build again' >&2
  else
    echo 'could not touch the sources that compile a path in; tests may look in the old folder' >&2
  fi
fi

[ "${OT_SEED_TARGET:-1}" != 0 ] || exit 0
[ "$(uname -s)" = Darwin ] || exit 0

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

# Clone the dev profile of the target dir $1 into $2, without the parts above.
seed() {
  [ -d "$1/debug/build" ] || return 0
  mkdir -p "$2/debug/build" || return 1
  for file in .rustc_info.json CACHEDIR.TAG; do
    [ ! -f "$1/$file" ] || cp -c -p "$1/$file" "$2/$file" || return 1
  done
  # One cp for all of them: a process each would cost more than the clones. In a
  # subshell, whose argument list becomes the units to clone.
  (
    into="$2/debug/build/"
    cd "$1/debug/build" || exit 1
    set --
    for unit in *; do
      case "$unit" in
        ot | otd | ot-* | xtask) ;;
        *) set -- "$@" "$unit" ;;
      esac
    done
    [ "$#" -eq 0 ] || cp -c -R -p "$@" "$into"
  )
}

to="$worktree/target.noindex"
if seed "$from" "$to" 2>/dev/null &&
  # The gate's own target dirs hold a second set of third-party units.
  { [ ! -d "$from/sqlx-prepare" ] || seed "$from/sqlx-prepare" "$to/sqlx-prepare" 2>/dev/null; } &&
  { [ ! -d "$from/test-bins" ] || seed "$from/test-bins" "$to/test-bins" 2>/dev/null; }; then
  printf '%s\n' "$worktree" >"$built_for"
  echo "seeded target.noindex/ with the third-party units of $from" >&2
else
  # Only what this script just made: target.noindex/ did not exist a moment ago.
  rm -rf "$to"
  echo 'could not seed target.noindex/; the worktree builds from scratch' >&2
fi
exit 0
