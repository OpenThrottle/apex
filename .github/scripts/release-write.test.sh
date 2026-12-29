#!/usr/bin/env bash
# Tests for release-write.sh with a fake `gh` and throwaway git repositories. No network. Run by
# `cargo xtask ci` (see xtask/src/validate_task.rs); by hand: bash .github/scripts/release-write.test.sh
set -euo pipefail

SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/release-write.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# Leave out the machine's git config and, under a git hook, the outer repository.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
checks=0 failures=0

mkdir "$TMP/bin"
cat >"$TMP/bin/gh" <<'GH'
#!/usr/bin/env bash
printf '%s\n' "$@" >"$FAKE_ARGS"
if [[ -n "$FAKE_ERROR" ]]; then echo "$FAKE_ERROR" >&2; exit 4; fi
echo "https://example.com/release"
GH
chmod +x "$TMP/bin/gh"
export PATH="$TMP/bin:$PATH" FAKE_ARGS="$TMP/args"

# main moves on after the release's commit is checked out (shallow, as actions/checkout does).
commit() { git -C "$TMP/origin" add -A && git -C "$TMP/origin" commit -qm "$1"; }
git init -q -b main "$TMP/origin"
mkdir -p "$TMP/origin/.github/workflows"
echo one >"$TMP/origin/.github/workflows/release.yml"
commit one
git clone -q --depth=1 "file://$TMP/origin" "$TMP/work"

# check <name> <expected exit> <gh's error> <text the output must have> [<text it must not have>]
check() {
  local name="$1" want="$2" got=0 ok=1
  (cd "$TMP/work" && FAKE_ERROR="$3" bash "$SCRIPT" edit v1 --title "two words") >"$TMP/out" 2>&1 || got=$?
  checks=$((checks + 1))
  [[ "$got" == "$want" ]] || ok=0
  grep -qF -- "$4" "$TMP/out" || ok=0
  if [[ -n "${5:-}" ]] && grep -qF -- "$5" "$TMP/out"; then ok=0; fi
  [[ "$(cat "$FAKE_ARGS")" == $'release\nedit\nv1\n--title\ntwo words' ]] || ok=0
  if [[ "$ok" == 0 ]]; then
    failures=$((failures + 1))
    echo "FAILED: $name (exit $got, expected $want)" >&2
    cat "$TMP/out" >&2
  fi
}

refused="HTTP 403: Resource not accessible by integration (https://api.github.com/x)"
check "a refusal with main unmoved" 4 "$refused" "that is not the cause"
echo code >"$TMP/origin/code.rs"
commit two
check "a refusal after a change outside workflows" 4 "$refused" "that is not the cause"
echo two >"$TMP/origin/.github/workflows/release.yml"
echo new >"$TMP/origin/.github/workflows/new.yml"
commit three
check "a refusal after a workflow change names the files" 4 "$refused" \
  "(.github/workflows/new.yml, .github/workflows/release.yml)"
check "it gives the next step" 4 "$refused" "gh workflow run release.yml --ref main -f build_only=false"
check "it keeps gh's own error" 4 "$refused" "$refused"
check "a 404 is explained too" 4 "HTTP 404: Not Found" "main's workflow files differ"
check "another error is left alone" 4 "HTTP 422: Validation Failed" "HTTP 422" "::error::"
check "a release GitHub accepts goes through" 0 "" "https://example.com/release" "::error::"
git -C "$TMP/work" remote set-url origin "file://$TMP/gone"
check "main cannot be read" 4 "$refused" "main could not be read"

echo "release-write.test.sh: $checks checks, $failures failed"
[ "$failures" = 0 ]
