#!/usr/bin/env python3
"""Keep source file times stable across release runs, so cargo reuses the cached build units.

    source-times.py restore <manifest>
    source-times.py save <manifest>

Cargo decides whether a unit is fresh by its sources' mtimes, and a checkout gives every file a new
one. The manifest, saved in the build cache beside the units, holds each tracked file's content hash
and mtime. `restore` (after the checkout and the cache restore, before any cargo command) gives a
file whose content the manifest knows its recorded time; a changed or new file keeps its checkout
time. `save` (after the build) records what is there now.

The recorded time is when that content was first seen, never one old fixed date: a cached unit that
an earlier run did not rebuild must still be older than a source that changed since. For the same
reason only the last state is kept: content that changes and changes back counts as new.

A directory is treated the same way, by a hash of its tracked children's names, because
`rerun-if-changed` on a folder also reads the folder's own mtime (a deleted file shows only there).

A missing or unreadable manifest is not an error: every file keeps its checkout time, and the build
is a full one. Run it from anywhere in the worktree. Tests: source-times.test.py; docs/release.md,
"The build cache".
"""

import hashlib
import json
import os
import subprocess
import sys

VERSION = 1


def tracked(root):
    """Every tracked file, and every directory that holds one with its children's names."""
    out = subprocess.run(
        ["git", "-C", root, "ls-files", "-z"], check=True, stdout=subprocess.PIPE
    ).stdout
    files = sorted({os.fsdecode(name) for name in out.split(b"\0") if name})
    directories = {}
    for path in files:
        while path:
            parent, name = os.path.split(path)
            directories.setdefault(parent or ".", set()).add(name)
            path = parent
    return files, directories


def file_hash(path):
    """The content's hash; a symlink's is its target path's. None for what is not a file."""
    digest = hashlib.sha256()
    if os.path.islink(path):
        digest.update(b"link\0" + os.fsencode(os.readlink(path)))
    elif os.path.isfile(path):
        with open(path, "rb") as source:
            for block in iter(lambda: source.read(1 << 20), b""):
                digest.update(block)
    else:
        return None
    return digest.hexdigest()


def current(root):
    """`{path: hash}` for every tracked file and directory in the checkout."""
    files, directories = tracked(root)
    hashes = {path: file_hash(os.path.join(root, path)) for path in files}
    for path, names in directories.items():
        if os.path.isdir(os.path.join(root, path)):
            listing = b"\0".join(sorted(os.fsencode(name) for name in names))
            hashes[path] = "dir:" + hashlib.sha256(listing).hexdigest()
    return {path: digest for path, digest in hashes.items() if digest is not None}


def load(manifest):
    """The manifest's `{path: [hash, mtime_ns]}`; empty when it is missing or unreadable."""
    try:
        with open(manifest, encoding="utf-8") as source:
            data = json.load(source)
        if data["version"] != VERSION:
            raise ValueError(f"version {data['version']!r}, expected {VERSION}")
        entries = {}
        for path, (digest, mtime) in data["entries"].items():
            if not isinstance(digest, str) or type(mtime) is not int:
                raise ValueError(f"bad entry for {path!r}")
            entries[path] = (digest, mtime)
        return entries
    except FileNotFoundError:
        print(f"source-times: no manifest at {manifest}; every file keeps its checkout time")
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        print(f"source-times: cannot read {manifest} ({error}); every file keeps its checkout time")
    return {}


def restore(root, manifest):
    entries = load(manifest)
    if not entries:
        return
    fresh = []
    hashes = current(root)
    for path, digest in hashes.items():
        recorded = entries.get(path)
        if recorded and recorded[0] == digest:
            times = (recorded[1], recorded[1])
            os.utime(os.path.join(root, path), ns=times, follow_symlinks=False)
        else:
            fresh.append(path)
    print(f"source-times: {len(hashes) - len(fresh)} unchanged, {len(fresh)} changed or new")
    for path in sorted(fresh)[:50]:
        print(f"  {path}")
    if len(fresh) > 50:
        print(f"  and {len(fresh) - 50} more")


def save(root, manifest):
    entries = {
        path: [digest, os.lstat(os.path.join(root, path)).st_mtime_ns]
        for path, digest in current(root).items()
    }
    os.makedirs(os.path.dirname(os.path.abspath(manifest)), exist_ok=True)
    partial = manifest + ".partial"
    with open(partial, "w", encoding="utf-8") as out:
        json.dump({"version": VERSION, "entries": entries}, out)
    os.replace(partial, manifest)
    print(f"source-times: recorded {len(entries)} files and directories in {manifest}")


def main(argv):
    commands = {"restore": restore, "save": save}
    if len(argv) != 3 or argv[1] not in commands:
        print("usage: source-times.py restore|save <manifest>", file=sys.stderr)
        return 2
    root = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"], check=True, stdout=subprocess.PIPE
    ).stdout
    commands[argv[1]](os.fsdecode(root.rstrip(b"\n")), argv[2])
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
