#!/usr/bin/env bash
# Run `gh release <arguments>` and say what to do when GitHub refuses it: release-write.sh <arguments…>
#
# GitHub wants the "workflows" permission to create or edit a release whose target commit has other
# files in .github/workflows/ than the default branch, and GITHUB_TOKEN can never have it. So a
# release can be refused when a workflow changed on main while it built. GitHub does not refuse every
# such release, so this tries first and explains after (docs/release.md, "When a workflow changed on
# main during a release").
#
# Run it in a checkout of the release's commit; a shallow one is enough. Exits with gh's own status.
set -euo pipefail

err="$(mktemp)"
trap 'rm -f "$err"' EXIT
status=0
gh release "$@" 2>"$err" || status=$?
cat "$err" >&2
if ((status == 0)) || ! grep -qE 'HTTP 40[34]' "$err"; then exit "$status"; fi

if ! git fetch --quiet --depth=1 origin main \
  || ! changed="$(git diff --name-only HEAD FETCH_HEAD -- .github/workflows)"; then
  echo "::error::GitHub refused the release, and main could not be read to see whether its workflow files changed (docs/release.md, \"When a workflow changed on main during a release\")."
elif [[ -n "$changed" ]]; then
  echo "::error::GitHub refused the release: main's workflow files differ from this commit's (${changed//$'\n'/, }), and GITHUB_TOKEN may not release such a commit. Re-running this job will not help while they differ. Release main's head instead: its own Release run does that; if none is queued or running, start one with: gh workflow run release.yml --ref main -f build_only=false (docs/release.md, \"When a workflow changed on main during a release\")."
else
  echo "::error::GitHub refused the release, but main's workflow files are the same as this commit's, so that is not the cause. Check the publish job's permissions and the tag rulesets."
fi
exit "$status"
