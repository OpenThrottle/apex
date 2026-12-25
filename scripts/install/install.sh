#!/bin/sh
# Install otd, ot and ot-mcp from an OpenThrottle release, without the desktop app.
#
#   curl -fsSL https://github.com/OpenThrottle/apex/releases/latest/download/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --nightly
#
# Options:
#   --nightly        the newest release of all; the default is the newest Stable one
#   --prefix <dir>   install into <dir>/bin instead of ~/.local/bin
#   --uninstall      remove what an install into the same prefix put there
#
# For tests, OT_INSTALL_RELEASE_DIR names a folder to read instead of GitHub: releases.json (the
# releases API's list) and one folder per tag holding its assets. OT_INSTALL_PUBLIC_KEY then
# replaces the signing key, and only then.
#
# Everything runs from `main`, called on the last line, so a download cut short runs nothing.

set -eu

REPO="OpenThrottle/apex"
# keys/update.pub, which the in-app updater also compiles in.
PUBLIC_KEY="U0zy7nhTGDShtyZn6zclPMyCCrJaeQISszWevbM0jd0xh4YMwvUZUQ2D"
BINARIES="otd ot ot-mcp"

say() { printf '%s\n' "$*"; }
die() {
  printf 'install.sh: %s\n' "$*" >&2
  exit 1
}

usage() {
  say "usage: install.sh [--nightly] [--prefix <dir>] [--uninstall]"
}

# Fetch <feed | tag/name> into a file.
fetch() {
  if [ -n "${OT_INSTALL_RELEASE_DIR:-}" ]; then
    case "$1" in
      feed) cp "$OT_INSTALL_RELEASE_DIR/releases.json" "$2" ;;
      *) cp "$OT_INSTALL_RELEASE_DIR/$1" "$2" ;;
    esac
    return
  fi
  case "$1" in
    feed) url="https://api.github.com/repos/$REPO/releases?per_page=100" ;;
    *) url="https://github.com/$REPO/releases/download/$1" ;;
  esac
  curl --proto '=https' --tlsv1.2 -fsSL -o "$2" "$url"
}

detect_platform() {
  case "$(uname -s)" in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) die "unsupported system: $(uname -s) (on Windows use install.ps1)" ;;
  esac
  case "$(uname -m)" in
    arm64 | aarch64) arch=arm64 ;;
    x86_64 | amd64) arch=x86_64 ;;
    *) die "unsupported architecture: $(uname -m)" ;;
  esac
  # A shell running under Rosetta says x86_64 on an Apple silicon Mac.
  if [ "$os" = macos ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    arch=arm64
  fi
}

# The newest version tag on the track in a releases list: $1 the JSON file, $2 is 1 for Nightly.
# Drafts are never taken, and Stable skips prereleases.
newest_tag() {
  tr '{}[],' '[\n*]' <"$1" | awk -v nightly="$2" '
    /"tag_name"[ \t]*:/ {
      tag = $0
      sub(/.*"tag_name"[ \t]*:[ \t]*"/, "", tag)
      sub(/".*/, "", tag)
      draft = 0
    }
    /"draft"[ \t]*:/ { draft = ($0 ~ /true/) }
    /"prerelease"[ \t]*:/ {
      if (tag != "" && !draft && (nightly == 1 || $0 !~ /true/)) print tag
      tag = ""
    }
  ' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sed 's/^v//' |
    sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    die "neither sha256sum nor shasum is here, so the download cannot be checked"
  fi
}

# Check SHA256SUMS against its signature, when this machine has a minisign that can.
verify_signature() {
  if ! command -v minisign >/dev/null 2>&1; then
    say "minisign is not installed: checking the checksum only"
    return
  fi
  # The release key is SLH-DSA, which minisign before 2.0 cannot read.
  if ! minisign -h 2>&1 | grep -q 'SLH-DSA'; then
    say "this minisign is too old for the release signature: checking the checksum only"
    return
  fi
  fetch "$tag/SHA256SUMS.sig" "$work/SHA256SUMS.sig" || die "$tag has no SHA256SUMS.sig"
  key="$PUBLIC_KEY"
  if [ -n "${OT_INSTALL_RELEASE_DIR:-}" ]; then
    key="${OT_INSTALL_PUBLIC_KEY:-$PUBLIC_KEY}"
  fi
  minisign -V -q -P "$key" -m "$work/SHA256SUMS" -x "$work/SHA256SUMS.sig" >/dev/null 2>&1 ||
    die "the signature on SHA256SUMS is wrong; nothing was installed"
  say "signature verified"
}

uninstall() {
  if [ ! -f "$manifest" ]; then
    say "nothing to remove: this script installed nothing in $prefix (give the --prefix it was installed with)"
    return
  fi
  # A service that runs this otd goes first, or the manager keeps trying to start a missing file.
  for file in "$HOME/Library/LaunchAgents/ai.openthrottle.otd.plist" \
    "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/otd.service"; do
    if [ -f "$file" ] && grep -qF "$bin_dir/otd" "$file"; then
      "$bin_dir/ot" service uninstall || say "could not remove the otd service: delete $file"
    fi
  done
  for name in $BINARIES; do
    rm -f "$bin_dir/$name"
  done
  rm -f "$manifest"
  rmdir "${manifest%/*}" 2>/dev/null || true
  rm -f "$HOME/.openthrottle/apex/install-method"
  say "removed otd, ot and ot-mcp from $bin_dir"
  say "your data stays in ~/.openthrottle. A running otd keeps running until you stop it (pkill otd)."
}

install() {
  detect_platform
  # A link is someone else's: `ot cli install` points these at the app bundle.
  for name in $BINARIES; do
    if [ -L "$bin_dir/$name" ]; then
      die "$bin_dir/$name is a link this script did not make (the app's \`ot cli uninstall\` removes its own); nothing was installed"
    fi
  done
  if [ -z "${OT_INSTALL_RELEASE_DIR:-}" ]; then
    command -v curl >/dev/null 2>&1 || die "curl is needed"
  fi

  work="$(mktemp -d)"
  trap 'rm -rf "$work"; for name in $BINARIES; do rm -f "$bin_dir/.$name.new"; done' EXIT
  trap 'exit 1' HUP INT TERM

  fetch feed "$work/releases.json" || die "could not read the release list (offline, or GitHub's rate limit)"
  version="$(newest_tag "$work/releases.json" "$nightly")"
  [ -n "$version" ] || die "no $track release was found"
  tag="v$version"
  tarball="ot-cli-$version-$os-$arch.tar.gz"
  say "installing OpenThrottle $version ($track) for $os $arch"

  fetch "$tag/SHA256SUMS" "$work/SHA256SUMS" || die "$tag has no SHA256SUMS"
  verify_signature
  expected="$(awk -v name="$tarball" '$2 == name || $2 == "*" name {print $1; exit}' "$work/SHA256SUMS")"
  [ -n "$expected" ] || die "$tag has no command-line build for $os $arch yet"
  fetch "$tag/$tarball" "$work/$tarball" || die "could not download $tarball"
  [ "$(sha256_of "$work/$tarball")" = "$expected" ] ||
    die "$tarball does not match its checksum; nothing was installed"

  mkdir "$work/unpacked"
  # shellcheck disable=SC2086 # the three names are three arguments
  tar -xzf "$work/$tarball" -C "$work/unpacked" $BINARIES || die "$tarball does not hold $BINARIES"
  for name in $BINARIES; do
    if [ ! -f "$work/unpacked/$name" ] || [ -L "$work/unpacked/$name" ]; then
      die "$tarball has no $name; nothing was installed"
    fi
  done

  mkdir -p "$bin_dir" "${manifest%/*}"
  # Copy all three beside their places first, then rename: a full disk changes nothing, and a
  # running binary is replaced rather than written over.
  for name in $BINARIES; do
    cp "$work/unpacked/$name" "$bin_dir/.$name.new"
    chmod 755 "$bin_dir/.$name.new"
  done
  : >"$manifest"
  for name in $BINARIES; do
    mv -f "$bin_dir/.$name.new" "$bin_dir/$name"
    say "$bin_dir/$name" >>"$manifest"
  done

  # The marker makes otd update itself (`installMethod` is `script`). Under sudo, HOME may be the
  # user's, where a root-owned data folder would lock them out.
  if [ -z "${SUDO_USER:-}" ]; then
    (umask 077 && mkdir -p "$HOME/.openthrottle/apex")
    say script >"$HOME/.openthrottle/apex/install-method"
  else
    say "run under sudo: this install will not update itself"
  fi

  say ""
  say "installed otd, ot and ot-mcp in $bin_dir"
  case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) say "add it to your PATH:  export PATH=\"$bin_dir:\$PATH\"" ;;
  esac
  say ""
  say "next:"
  # `ot service` is not in every release.
  if "$bin_dir/ot" service --help >/dev/null 2>&1; then
    say "  ot service install   # start otd at login"
  else
    say "  ot daemon start      # start otd"
  fi
  say "  ot doctor            # check it and your agent CLIs"
}

main() {
  nightly=0
  track=Stable
  prefix=""
  remove=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --nightly)
        nightly=1
        track=Nightly
        ;;
      --prefix)
        if [ $# -lt 2 ] || [ -z "$2" ]; then die "--prefix needs a folder"; fi
        prefix="$2"
        shift
        ;;
      --prefix=?*) prefix="${1#--prefix=}" ;;
      --uninstall) remove=1 ;;
      -h | --help)
        usage
        return
        ;;
      *)
        usage >&2
        die "unknown option: $1"
        ;;
    esac
    shift
  done

  [ -n "${HOME:-}" ] || die "HOME is not set"
  if [ -z "$prefix" ]; then
    [ "$(id -u)" != 0 ] || die "not installing as root into root's home; run as yourself, or give --prefix"
    prefix="$HOME/.local"
  fi
  case "$prefix" in
    /*) ;;
    *) prefix="$PWD/$prefix" ;;
  esac
  bin_dir="$prefix/bin"
  manifest="$prefix/share/openthrottle/install-files"

  if [ "$remove" = 1 ]; then
    uninstall
  else
    install
  fi
}

main "$@"
