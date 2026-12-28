#!/usr/bin/env bash
# Tests for bump-cask.sh on a made-up cask. No network. Run by `cargo xtask ci` (see
# xtask/src/validate_task.rs); run by hand: bash .github/scripts/bump-cask.test.sh
set -euo pipefail

SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/bump-cask.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
CASK="$TMP/cask.rb"
A="$(printf 'a%.0s' {1..64})" B="$(printf 'b%.0s' {1..64})"
C="$(printf 'c%.0s' {1..64})" D="$(printf 'd%.0s' {1..64})"
checks=0 failures=0

# A cask at <version> with these checksums.
cask() {
  cat <<RB
cask "openthrottle" do
  arch arm: "arm64", intel: "x86_64"

  version "$1"
  sha256 arm:   "$2",
         intel: "$3"

  url "https://example.com/v#{version}/OpenThrottle-#{version}-macos-#{arch}.dmg"
end
RB
}

# check <name> <expected exit> <expected cask> <bump-cask.sh arguments after the cask…>
check() {
  local name="$1" want="$2" expected="$3" got=0
  shift 3
  bash "$SCRIPT" "$CASK" "$@" >"$TMP/out" 2>&1 || got=$?
  checks=$((checks + 1))
  if [ "$got" != "$want" ] || [ "$(cat "$CASK")" != "$expected" ]; then
    failures=$((failures + 1))
    echo "FAILED: $name (exit $got, expected $want)" >&2
    cat "$TMP/out" "$CASK" >&2
  fi
}

old="$(cask 0.1.9 "$A" "$B")"
reset() { printf '%s\n' "$old" >"$CASK"; }

reset; check "a newer version sets all three" 0 "$(cask 0.1.21 "$C" "$D")" 0.1.21 "$C" "$D"
check "the same version again changes nothing" 0 "$(cask 0.1.21 "$C" "$D")" 0.1.21 "$C" "$D"
check "an older version is left alone" 0 "$(cask 0.1.21 "$C" "$D")" 0.1.10 "$A" "$B"
reset; check "a bad version" 1 "$old" v0.1.21 "$C" "$D"
reset; check "a bad arm64 checksum" 1 "$old" 0.1.21 abc "$D"
reset; check "a bad x86_64 checksum" 1 "$old" 0.1.21 "$C" ""
reset; check "one checksum for both" 1 "$old" 0.1.21 "$C" "$C"
reset; check "a missing argument" 2 "$old" 0.1.21 "$C"

old="$(printf 'cask "openthrottle" do\n  version "0.1.19"\n  sha256 "%s"\nend' "$A")"
reset; check "a cask with one checksum" 1 "$old" 0.1.21 "$C" "$D"
old="$(cask 0.1.9 "$A" "$B" | sed 's/^  version .*/&\n&/')"
reset; check "two version lines" 1 "$old" 0.1.21 "$C" "$D"

echo "bump-cask.test.sh: $checks checks, $failures failed"
[ "$failures" = 0 ]
