#!/usr/bin/env bash
# Check a release's SHA256SUMS.sig against the public key committed in the repo, then each file
# against SHA256SUMS: verify-release.sh <dir holding the downloaded assets> [public key file]
#   gh release download v1.2.3 --dir /tmp/rel && .github/scripts/verify-release.sh /tmp/rel
set -euo pipefail
dir="${1:?usage: verify-release.sh <asset dir> [public key]}"
pub="${2:-$(dirname "$0")/../../keys/update.pub}"
minisign -V -p "$pub" -m "$dir/SHA256SUMS" -x "$dir/SHA256SUMS.sig"
cd "$dir"
if command -v sha256sum >/dev/null; then sha256sum -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS; fi
