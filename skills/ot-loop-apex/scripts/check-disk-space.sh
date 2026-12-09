#!/usr/bin/env bash
#
# ot-loop-apex: CHECK-DISK-SPACE — is there room for a fresh worktree build?
#
# Called once from ot-loop-apex § Setup step 3, before the worktree is created. A
# cargo build of a workspace takes many GB per worktree, and an unattended run
# that fills the disk dies mid-task with its work uncommitted (and, the disk
# being full, not even stashable). This check stops the run before any task
# starts instead.
#
# What it measures — free space (`df -Pk`, the Available column) on the volume
# holding each of:
#   1. The worktree root for the current repo, resolved by ot-worktree's own
#      ladder (`resolve_worktree_root`, sourced from the sibling skill) so the
#      ladder is never restated here. Without that skill: $HOME/.openthrottle/worktrees.
#      The root may not exist yet; the nearest existing ancestor is measured.
#   2. ${TMPDIR:-/tmp}.
# Paths on one filesystem (the normal case on macOS) are reported once.
#
# Threshold: LOOP_MIN_FREE_GB, default 30. 0 disables the check. Not prefixed
# OPENTHROTTLE_: otd strips that prefix from a loop command's environment. In a
# headless run otd passes it through only when its own environment also lists it
# in OPENTHROTTLE_AGENT_ENV_PASSTHROUGH.
#
# Fail-open: a volume `df` cannot measure warns on stderr and passes. A check
# that cannot measure must never block a run.

set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: check-disk-space.sh [-h|--help]

Check that the volumes holding this repo's worktree root and $TMPDIR each have
enough free space for a fresh worktree build. Prints one line per volume.

Environment:
  LOOP_MIN_FREE_GB               Required free space in GB per volume
                                 (default 30; 0 skips the check). In a
                                 headless otd run, also list it in otd's
                                 OPENTHROTTLE_AGENT_ENV_PASSTHROUGH.
  OPENTHROTTLE_WORKTREE_ROOT     Where worktrees live (ot-worktree's ladder).

Exit codes:
  0  every volume has at least the required space, the check is disabled, or a
     volume could not be measured (warned on stderr)
  1  a volume is below the threshold; what to clean is printed
  2  usage error (unknown argument, non-numeric threshold)
USAGE
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    -h | --help)
      usage
      exit 0
      ;;
    *)
      printf 'check-disk-space: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

min_gb="${LOOP_MIN_FREE_GB:-30}"
case "$min_gb" in
  '' | *[!0-9]*)
    printf 'check-disk-space: LOOP_MIN_FREE_GB must be a whole number of GB (got %s)\n' "$min_gb" >&2
    exit 2
    ;;
esac
min_gb=$((10#$min_gb))

if [ "$min_gb" -eq 0 ]; then
  echo "Disk space check skipped (LOOP_MIN_FREE_GB=0)."
  exit 0
fi

# The worktree root, by ot-worktree's ladder. Real path, so this works when run
# through the .claude/skills or .agents/skills symlinks.
script_dir="$(cd "$(dirname "$0")" && pwd -P)"
worktree_scripts="$script_dir/../../ot-worktree/scripts"
worktree_root=""
if [ -f "$worktree_scripts/common.sh" ] && [ -f "$worktree_scripts/root.sh" ]; then
  # shellcheck source=skills/ot-worktree/scripts/common.sh
  . "$worktree_scripts/common.sh"
  # shellcheck source=skills/ot-worktree/scripts/root.sh
  . "$worktree_scripts/root.sh"
  if repo="$(git rev-parse --show-toplevel 2>/dev/null)"; then
    worktree_root="$(resolve_worktree_root "$repo" 2>/dev/null || true)"
  fi
fi
[ -n "$worktree_root" ] || worktree_root="$HOME/.openthrottle/worktrees"

# The nearest existing ancestor of a path: `df` needs something that exists.
existing_ancestor() {
  local p="$1"
  while [ ! -e "$p" ] && [ "$p" != "/" ] && [ -n "$p" ]; do
    p="$(dirname "$p")"
  done
  printf '%s' "${p:-/}"
}

seen_mounts=" "
low=0

# Report the volume holding $2 (labelled $1) once per filesystem.
check_path() {
  local label="$1" path="$2" probe line avail_kb mount free_gb
  probe="$(existing_ancestor "$path")"
  if ! line="$(df -Pk "$probe" 2>/dev/null | tail -n 1)" || [ -z "$line" ]; then
    printf 'check-disk-space: warning: could not measure free space for %s (%s); not blocking\n' "$label" "$path" >&2
    return 0
  fi
  # df -P: Filesystem 1024-blocks Used Available Capacity Mounted-on (mount may hold spaces).
  avail_kb="$(printf '%s\n' "$line" | awk '{print $4}')"
  mount="$(printf '%s\n' "$line" | awk '{for (i = 6; i <= NF; i++) printf "%s%s", $i, (i < NF ? " " : "")}')"
  case "$avail_kb" in
    '' | *[!0-9]*)
      printf 'check-disk-space: warning: unreadable df output for %s (%s); not blocking\n' "$label" "$path" >&2
      return 0
      ;;
  esac

  case "$seen_mounts" in
    *" $mount "*)
      printf '  (%s %s: same volume as above)\n' "$label" "$path"
      return 0
      ;;
  esac
  seen_mounts="$seen_mounts$mount "

  free_gb=$((avail_kb / 1024 / 1024))
  if [ "$free_gb" -lt "$min_gb" ]; then
    low=1
    printf 'LOW  %s: %d GB free, %d GB required (%s %s)\n' "$mount" "$free_gb" "$min_gb" "$label" "$path"
  else
    printf 'ok   %s: %d GB free, %d GB required (%s %s)\n' "$mount" "$free_gb" "$min_gb" "$label" "$path"
  fi
}

check_path "worktree root" "$worktree_root"
check_path "TMPDIR" "${TMPDIR:-/tmp}"

if [ "$low" -eq 1 ]; then
  cat <<EOF

Not enough free disk space for a fresh worktree build. Free some, then rerun:
  - run \`cargo clean\` in stale worktrees under $worktree_root
  - remove merged branches and their worktrees with /github-cleanup
Or set LOOP_MIN_FREE_GB lower (0 skips the check).
EOF
  exit 1
fi
exit 0
