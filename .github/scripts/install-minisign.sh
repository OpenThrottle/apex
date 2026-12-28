#!/usr/bin/env bash
# Install minisign 2 on a Linux runner: install-minisign.sh [bin dir, default /usr/local/bin]
#
# The release key (keys/update.pub) is an SLH-DSA key, which minisign before 2.0 cannot read, and
# Ubuntu packages 0.12. So take minisign's own Linux build, pinned by SHA-256: this binary is handed
# the signing key. To bump it, check the new tarball's .minisig against the key on minisign's site,
# then change the version and the checksum together.
set -euo pipefail
version=2.0.1
sha256=a6e6f0eb5affcd13b730fcd04acc0537c9260ef03eee0b510af2c35255c4273d
bin="${1:-/usr/local/bin}"

arch="$(uname -m)"
case "$arch" in
  x86_64 | aarch64) ;;
  *) echo "install-minisign.sh: no minisign build for $arch" >&2; exit 1 ;;
esac
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 5 --retry-all-errors --max-time 60 -o "$work/minisign.tar.gz" \
  "https://github.com/jedisct1/minisign/releases/download/$version/minisign-$version-linux.tar.gz"
echo "$sha256  $work/minisign.tar.gz" | sha256sum -c - >/dev/null || {
  echo "install-minisign.sh: minisign $version does not match its pinned SHA-256" >&2
  exit 1
}
tar -xzf "$work/minisign.tar.gz" -C "$work"
sudo=()
[ -w "$bin" ] || sudo=(sudo)
"${sudo[@]}" install -m 755 "$work/minisign-linux/$arch/minisign" "$bin/minisign"
"$bin/minisign" -v
