# Releasing apex on macOS and iOS

ADR-19 sets the shape: macOS ships as a notarized Developer ID DMG, iOS through TestFlight, no App
Store. Since 2026-12-07 (plan 9be2c046, overriding ADR-22) both ship the Dioxus
app as **OpenThrottle**; the frozen SwiftUI app ships as **OpenThrottle Beta**, a window with no daemon of
its own. `otd` updates the app itself (see *How an install updates*). `.github/workflows/release.yml` releases only OpenThrottle
(`package-dioxus` and `package-dioxus-mobile --upload`); Beta is no longer released, and
`package-macos` and `package-ios` remain for building it locally.

**An Apple Developer Program membership (paid, per year) is required** for everything marked "needs
membership" below: the Developer ID certificate, notarization, the iOS distribution certificate, the
provisioning profile and the App Store Connect API key. Without it the packaging commands still run,
ad-hoc signed, which is fine for local testing but not distributable (Gatekeeper rejects it on other
Macs).

## What a release contains

`OpenThrottle.app`, assembled by `cargo xtask package-dioxus`:

| Path in the bundle | What |
| --- | --- |
| `Contents/MacOS/ot-app` | The Dioxus app, built with `OT_APP_SOURCE=daemon`, so it talks to `otd` |
| `Contents/MacOS/otd`, `ot`, `ot-mcp` | The release binaries (`otd` finds `ot` beside itself) |
| `Contents/Library/LaunchAgents/ai.openthrottle.otd.plist` | The launchd agent for `otd`: `BundleProgram` into the bundle, `RunAtLoad`, `KeepAlive` on crash only (a clean exit such as `ot daemon stop` stays stopped) |

On first launch the app registers that agent with `SMAppService` (`applications/app/src/daemon_agent.rs`),
so `otd` starts at login and survives the app closing (ADR-12). The plist passes no `--tcp`: whether the login-item daemon serves phones is the saved **Phone access** setting (Settings in the app, or `ot phone-access on`), which `otd` reads from its data folder at start (see [docs/remote-access.md](remote-access.md)). macOS may ask the user to approve it
under System Settings, Login Items; the menu-bar item shows "Approve OpenThrottle in Login Items" and
opens that pane (the Dioxus app has no menu-bar item yet: it prints the hint to its log, and the user
allows it in System Settings, Login Items). A build outside a bundle (`cargo run`, `dx serve`) registers
nothing.

There are two DMGs, one per Mac architecture, each built natively on a runner of its own
(`macos-26` for arm64, `macos-26-intel` for x86_64): `package-dioxus` refuses a macOS `--target` for
another architecture, since `otd`, `ot` and `ot-mcp` are built for the host. They are not merged into a
universal DMG. A DMG made on an Intel Mac is named `OpenThrottle-<version>-macos-x86_64.dmg`.

### The daemon's PATH

launchd starts `otd` with the fixed PATH in the plist (`/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin`),
which hides `claude`, `codex`, `git` and `gh` when they live elsewhere. The plist therefore passes
`--resolve-path`, and `otd` resolves a PATH before it starts its runtime. Run from a terminal without the
flag, `otd` keeps the PATH it inherited.

With the flag, `otd` runs `$SHELL -l -i -c` (zsh, bash or fish) to read the PATH of a login, interactive
shell, because `~/.zprofile` and `~/.zshrc` each add entries. The shell gets `/dev/null` for stdin and 3
seconds; on a timeout `otd` kills its whole process group. Any other shell skips straight to the fallbacks.
The result is the `extra_path` entries first, then exactly one of these, duplicates removed:

1. the login shell's PATH, which `otd` saves to `<data>/last-good-path` on success (source `login_shell`);
2. the last good PATH, when the shell failed (`last_good`);
3. the static plist PATH (`static`).

`ot path show` prints the resolved PATH, `extra_path` and the source. `ot path add <dir>` and
`ot path remove <dir>` edit `extra_path`, for a tool the shell does not put on PATH. A change applies when
the daemon restarts (Restart Daemon in the menu-bar item). `ot doctor` reports the source and where the
daemon found `git` and `gh`, and the menu-bar item shows "Claude Code not found" with the `ot path add` fix
when the daemon cannot find `claude`.

### Command-line tools and MCP registration

`ot` and `ot-mcp` live inside the bundle, so nothing finds them on PATH until the user links them.
Settings, General offers this and nothing prompts for it at first launch:

```bash
ot cli install      # symlink ot and ot-mcp (never otd) to the bundle
ot cli status
ot cli uninstall    # --dir <dir> picks the folder, --force replaces an unrelated file
```

The folder is `~/.local/bin` when the daemon's PATH contains it, else `/usr/local/bin`. When the user
cannot write to it the command exits 77, and the app reruns it through an administrator prompt. It never
overwrites a file or a link that does not point into an `OpenThrottle.app` unless `--force` is given.

The app also connects the agents. `ot mcp install [--client claude|codex]` registers `openthrottle-apex` at
user scope, with the canonical path of the bundle's `ot-mcp` (never a symlink). The first time the packaged
app launches it shows a "Connect Claude Code" sheet (with "Also connect Codex" when Codex is installed). The
sheet is skipped when Claude Code is already connected, missing, or registered by hand, and "Not now" is
final: Settings then shows "Not connected" and `ot doctor` warns. At every launch the app runs
`ot mcp repair`, which re-points a stale entry at the current bundle (after the app moved) and leaves a
customised entry alone. A project `.mcp.json` entry still wins in Claude Code. See
[applications/mcp/README.md](../applications/mcp/README.md).

## Removing OpenThrottle

**From the app:** Settings → General → **Uninstall OpenThrottle…**. It unregisters the login item,
then runs `ot uninstall --app`, which removes the `openthrottle-apex` registration from Claude Code and
Codex, the `ot` and `ot-mcp` links, and stops `otd`. Links in `/usr/local/bin` come off through an
administrator prompt. Tick **Delete my data** to also delete `~/.openthrottle/apex` (the database,
settings, logs and phone pairing) and the app's preferences, permanently. The app ends with a checklist,
with a retry command for anything that failed, reveals itself in Finder and quits; drag it to the Trash.

**Headless:** `ot uninstall` does the same, without the login item:

```bash
ot uninstall                  # registrations, links, the daemon
ot uninstall --delete-data    # and ~/.openthrottle/apex
ot uninstall --dry-run        # say what would go, and how much live work would stop
```

While the app's login item is registered, `ot uninstall` refuses (exit 78) and points to the app,
because launchd would only restart `otd`. `--force` goes ahead and leaves the login item registered.
Exit 77 means only the links are left and need an administrator: rerun `sudo ot cli uninstall`.

**After trashing the app first**, `ot` points at nothing, so clean up by hand:

```bash
claude mcp remove openthrottle-apex --scope user
codex mcp remove openthrottle-apex
rm ~/.local/bin/ot ~/.local/bin/ot-mcp          # or /usr/local/bin, with sudo
rm -rf ~/.openthrottle/apex                     # only to delete your data too
```

macOS removes the login item with the app. Nothing ever deletes `~/.openthrottle/repositories`,
`~/.openthrottle/worktrees` or `~/.openthrottle/models`: your clones, worktrees and the model cache
v1 shares stay.

## Cutting a release

**Every merge to main that touches code publishes a patch release, as a Nightly prerelease** (see "Tracks" below; `promote.yml` makes one Stable). Nothing is run by hand.
`.github/workflows/release.yml` starts on the push, picks the version, builds, and publishes.

- **Version:** a patch bump of the highest `vX.Y.Z` tag (`v0.1.0` becomes `v0.1.1`). Prerelease and
  test tags such as `v0.0.1-rc.1` are ignored. `Cargo.toml` stays at `0.0.0`; the tag is the only
  version source.
- **Docs-only merges do not release.** A push that changes only `docs/**`, `*.md` files or
  `.github/ISSUE_TEMPLATE/**` is ignored.
- **Merges that land close together:** the workflow uses `concurrency: { group: release,
  cancel-in-progress: false }`. The running release is never cancelled, so no draft is left half
  filled. GitHub keeps only the newest waiting run and cancels older waiting ones, so the newest
  merge wins and the ones it replaced get no release of their own (their changes ship in it). A
  release's arm64 build takes about 28 minutes when the build cache is current and no library crate
  changed, about 40 to 65 when one did, and about an hour without a cache. The Intel build usually takes
  longer (median 65 minutes) and the release waits for both, so expect it to trail the merge. See *Build timings* for the parts.
- **A minor or major release:** push the tag by hand, from the commit to release.

  ```bash
  git tag v0.2.0 && git push origin v0.2.0     # vX.Y.0 is a minor release, vX.0.0 a major one
  ```

  The workflow uses that tag as it is. A main push for a commit that already carries a `v*` tag
  makes no second release. Later merges bump the patch from the new tag (`v0.2.1`).
- **Manual run:** the Actions tab can start the workflow (`workflow_dispatch`). It is a dry run
  by default (`build_only` true, below). With `-f build_only=false` it releases, only from `main` or
  a `v*` tag: a run on `main` behaves like a main push and one on a tag like a pushed tag. On any
  other branch the `version` job sets no version, so every other job is skipped and nothing is published. The `runner` input picks the arm64 image (`macos-26` by default, or
  `macos-15`); the Intel build always runs on `macos-26-intel`:

  ```bash
  gh workflow run release.yml --ref main -f build_only=false -f runner=macos-15
  ```

  The jobs are described in *The publish job* below.

### A build-only run (the default manual run)

To measure a change to the release build before it merges, start a build-only run on its branch:

```bash
gh workflow run release.yml --ref <branch> -f build_only=true    # the default; add -f runner=macos-15 for the fallback image
```

It works on any ref, `main` included, and publishes nothing. The `version` job sets the placeholder
version `v0.0.0-build-<run number>` (no release ever uses it: only `vX.Y.Z` tags count) and
`publish=false`. The `desktop` jobs build, sign and notarize both DMGs with
`cargo xtask package-dioxus --require-notarized`, as a release does, and keep them as workflow
artifacts (`dmg-macos-arm64`, `dmg-macos-x86_64`, 7 days). The `ios` and `publish` jobs are skipped. The run is named
`Release build-only <branch> (<image>)`, and `release-retry.yml` never retries or counts it, even
when no runner picks it up: start it again by hand. It has a concurrency group of its own per ref,
so it never queues behind a release or replaces a waiting one. Its build cache is saved under the
branch, so a second build-only run on the branch measures a warm build of that branch.

Its log also says why each unit was compiled: the package step sets `CARGO_TERM_VERBOSE=true`, and
`DIOXUS_LOG` so that `dx` prints its cargo's lines too. Search the log for `Dirty`.

### The build cache

Each macOS job caches all of `target.noindex/`, workspace crates included, so a release compiles only
the crates that changed, what depends on them, and the binaries. The steps are in
`.github/actions/mac-release-setup` and `mac-release-save-cache`. Three parts make that work:

- **The entry.** Its key is `release-target-<name>-<rust>-<Xcode build>-<Cargo.lock hash>-<run id>-<attempt>`,
  where the name is `macos-26` or `macos-15` (arm64), `intel-macos-26` or `ios-macos-26`,
  so every run whose package step succeeded saves a new one, also when a later upload failed. A run
  restores the newest entry with its `Cargo.lock` hash, else the newest for its name and toolchain, from
  its own ref first and then from `main`. Another toolchain's units could never be reused, so a new Rust
  or Xcode version starts from an empty cache. Before saving, the job drops the packages and the linked
  binaries and runs `cargo xtask sweep --min-age 0`, which removes the units cargo can no longer reuse.
  A run whose package step failed saves none, so after a change to many crates each later run compiles them
  again until one passes.
  After saving, `.github/scripts/prune-build-cache.sh` deletes the ref's older entries for the same name,
  so `main` keeps one per name: each is about 1 GB, and the repository has 10 GB for all its caches.
- **The file times.** Cargo compares each source's modification time with the unit built from it, and a
  checkout gives every file a new one. `.github/scripts/source-times.py` keeps a manifest in the entry
  (`target.noindex/source-times.json`): each tracked file's content hash and time, and for each folder a
  hash of its file names, because a `rerun-if-changed` on a folder reads the folder's own time.
  `restore` gives an unchanged file or folder its recorded time back; a changed or new one keeps its
  checkout time. The recorded time is when a run first saw that content, so a unit that an earlier run
  did not rebuild (the iOS app, another feature set) is still older than a source that changed since.
  Without a readable manifest every file keeps its checkout time, and the build is a full one.
- **The registry.** `Swatinem/rust-cache` caches only the downloaded crates (`cache-targets: false`).

A build script or macro that reads a file without telling cargo is not rebuilt when that file changes:
add a `cargo::rerun-if-changed` line for it (see `crates/store/build.rs`).

**When a cached unit is suspected** (a release behaves as if a merged change were missing, a link error
that does not reproduce locally, or an entry that keeps growing), start a run with `clean`. It restores no
build units, compiles everything, and saves an entry that replaces the old one on that ref, for each job:

```bash
gh workflow run release.yml --ref main -f build_only=false -f clean=true     # a release, or
gh workflow run release.yml --ref <branch> -f build_only=true -f clean=true  # a cold build to measure
```

`gh cache list --key release-target-` shows the entries.

### Build timings

Every run of the release workflow, a build-only one too, sets `OT_CARGO_TIMINGS=1` for the package
step, so the helper build in `cargo xtask package-dioxus` (`otd`, `ot`, `ot-mcp`) runs with
`cargo build --timings`. Its reports are uploaded as the artifact `cargo-timings-macos-<arch>-<run id>-<attempt>`
(kept 14 days, uploaded even when the step fails) and then deleted, so they never reach the build
cache. Open `cargo-timing.html` in it for each unit's compile time and what ran in parallel:

```bash
gh run download <run id> -n cargo-timings-macos-arm64-<run id>-1 -D /tmp/timings && open /tmp/timings/cargo-timing.html
```

`dx bundle`'s own build is not in it. Locally, `OT_CARGO_TIMINGS=1 cargo xtask package-dioxus` does
the same, into `target.noindex/cargo-timings/`.

The arm64 build measured on macos-26 (plan 01a2a953), against 41 to 53 min for a warm release before it.
The first two are build-only runs of 2026-12-26, the last two real releases whose lowest rebuilt crate
was `ot-loop`, just below `ot-service`:

| Run | Whole job | Package step | dx bundle | Helper build | Units compiled (dx / helpers) |
| --- | --- | --- | --- | --- | --- |
| 51991149934, no build cache | 58m48 | 57m27 | 20m00 | 32m16 | everything |
| 52000658663, same commit, new version | 27m34 | 25m32 | 7m12 | 16m50 | 1 (`ot-app`) / 3 (`otd`, `ot`, `ot-mcp`) |
| 52687581124, v0.1.33 (#364) | 41m51 | 39m32 | 11m45 | 25m52 | 2 (`ot-ui`, `ot-app`) / 6 (`ot-loop`, `ot-issues`, `ot-service` and the three) |
| 52885772656, v0.1.39 (#372) | 59m14 | 56m20 | 9m55 | 44m20 | 1 (`ot-app`) / the same 6 |

The last two compiled the same helper units, so the gap between them is most likely the runner. `ot-service` and then
`otd`, one after the other, are nearly all of the helper build (24m23 of 25m52, and 41m51 of 44m20). A
change in a crate near the bottom, such as `ot-domain` or `ot-api`, rebuilds almost the whole workspace:
19 successful macos-26 releases from 2026-12-27 to 12-31 took 18 to 65 min, median 50.

The four binaries compile on every run: the cache leaves them out, since each carries the version. `gh run
view --log` can drop lines from these long logs; read the whole log with
`gh api --allow-escape-sequences repos/{owner}/{repo}/actions/jobs/<job id>/logs`.

### When no macOS runner is free

GitHub cancels a job that no hosted runner picks up within 15 minutes ("The job was not acquired by
Runner of type hosted even after multiple attempts"), and macOS arm64 runners are often short.
Rerunning the same run seldom helps: one commit's run failed this way four times in a row.
`.github/workflows/release-retry.yml` handles it without anyone stepping in:

- **Retry.** When a Release run on main ends with a `desktop` job cancelled for want of a runner,
  and the other one did not fail,
  the watcher waits five minutes and dispatches `release.yml` on main again. Retries build
  both architectures again and alternate the arm64 image, starting with the fallback: `macos-15`, `macos-26`, `macos-15`. Each is named
  `Release retry <n> (<image>)` in the Actions list, which is also how the watcher counts them.
  A build-only run (above) is never retried, counted or followed: the watcher starts for it,
  logs that it publishes nothing and stops.
- **One job follows every retry.** GitHub creates no `workflow_run` event for a run that
  `GITHUB_TOKEN` dispatched, so a retry cannot bring the watcher back; the `workflow_run` trigger
  only starts the chain for a push run. The one watcher job (`.github/scripts/release-follow.sh`)
  finds the run it dispatched (by its name and commit; a by-hand run in the same minute has another name), polls it until it completes, and then
  stops when it succeeded, when its `desktop` jobs had runners (a real build failure), when main moved
  on or the commit got a tag. When no runner picked it up again, it pauses, checks main again and
  dispatches the next retry. The job's 350-minute timeout covers three rounds of 15 minutes queued and
  a 5-minute pause, then one full build; one run is followed for at most 280 minutes.
- **No watcher is dropped.** Each watcher has its own concurrency group (`release-retry-<completed
  run id>`). A per-commit group holds one running and one pending run, and a newer pending run
  cancels the older pending one, so two completions on one commit during a third watcher's run could
  lose a retry. Before each dispatch the script looks at the commit's retry and daily runs: if one is
  queued or running, another watcher follows it and this one stops; the retries made are counted
  from the run names after the pause, so one attempt is never dispatched twice.
- **Only that case.** A build that ran and failed is not retried, nor a job a person cancelled. A
  commit main has moved past, or one already tagged, is left to the newer run, and a retry that
  starts after main moved on publishes nothing, so an older commit is never released after a
  newer one.
- **Cap.** After three retries for one commit the watcher stops and its run ends red, naming the
  commit and the run id of every attempt. A red **Release retry** run means that commit got no release: start one by hand with
  the command above.
- **Daily check.** At 06:00 UTC the same workflow checks main. If its head has no `v*` tag, changed
  more than the docs-only paths since the last release, and no Release run is queued or running, it
  dispatches one release on `macos-15` with `origin=daily` (the run is named `Release daily (macos-15)`,
  which only it makes, and is not counted as a retry), leaves a warning and follows that run with the same script,
  retrying if no runner picks it up. This catches a release lost any other
  way.
- **The fallback image.** `macos-15` arm64 ships Xcode 26 beside its default Xcode 16.4. The
  release's "Select an Xcode with the macOS 26 SDK" step switches to the newest Xcode 26 there, and
  fails when no Xcode with the macOS and iOS 26 SDKs is installed. Neither architecture's image is
  a fallback for the other: the DMG is built for the runner's architecture, and Intel has only `macos-26-intel`. Each image keeps its own build cache (above). Xcode 26's
  `actool` crashes compiling `AppIcon.icon` on a macOS 15 host (it needs frameworks only macOS 26
  has), so there `package-dioxus` copies the committed `applications/app/assets/AppIcon.compiled/`
  (`Assets.car`, `AppIcon.icns`, `icon-info.plist`) instead and prints
  `app icon: prebuilt copy (host macOS 15.x, actool needs 26)`. On macOS 26 or later it still runs
  `actool`. A copy that does not match `AppIcon.icon` fails the step before signing: after editing the
  icon, run `cargo xtask app-icon` on a macOS 26 Mac and commit the result (`cargo xtask app-icon --check`,
  part of the gate, needs no `actool`).

A release made by the workflow does not push a tag: a tag or release made with `GITHUB_TOKEN`
starts no other workflow. It builds first, then `gh release create vX.Y.Z --target $GITHUB_SHA`
creates the tag at the built commit. `promote.yml` calls `homebrew.yml` itself. If a ruleset
restricts creating `v*` tags, the token that creates the release needs a bypass.

Each `desktop` job imports the certificate into a temporary keychain, installs `dx` at the `dioxus` version in
`Cargo.lock`, runs `cargo xtask package-dioxus --require-notarized` (bundle, add the daemon, sign
with the hardened runtime, DMG, notarize, staple, SHA-256). When the iOS profile secret exists, the
`ios` job runs `cargo xtask package-dioxus-mobile --upload` beside them, which signs the IPA and uploads
it to TestFlight. Nothing waits for it, so a TestFlight failure does not hold back the desktop release,
and a failed desktop build does not hold back TestFlight. The tag becomes the bundle version (`v1.2.3-rc.1` becomes `1.2.3`); the run
number becomes the build number.

`--require-notarized` fails before the build when `APPLE_SIGNING_IDENTITY` or a notary credential is
missing, and after it unless the DMG is stapled and Gatekeeper accepts it, so a DMG that is not
notarized never reaches a release. The DMG cannot be downloaded without signing in to GitHub until
the draft is published. Check a download with `shasum -a 256 -c OpenThrottle-<version>-macos-<arch>.dmg.sha256`.

### "No space left on device"

On macOS `dx bundle` makes only the `.app` (`--package-types macos`). The one DMG is made afterwards, with the
daemon in the app, by `make_dmg` in `xtask/src/package.rs`. It gives `hdiutil` the image's size: the app's files, a
fifth more and 32 MiB. Left to estimate it, `hdiutil` can make the image too small and then fails with
`create failed - No space left on device`, however free the disk is. dx's own DMG, which was never shipped,
failed with that message in every Intel release from #379 to #384 (plan 01a2cf2d).

The package step prints a `free disk …` line before and after `dx bundle`, after the helper build and before
the DMG, the last with the size of the files and of the image. When the step fails, the step after it
prints `df -h` and the size of `target.noindex`. To read the error:

- **Plenty of free disk, and a path under `/Volumes/` in the error:** the image was too small. Raise the
  headroom in `image_mib`.
- **Little free disk:** the runner's disk is full. Free space on it before the build.

### The publish job

The `desktop` matrix builds each architecture on a runner of its own, checks with `lipo` that every binary
is for that architecture, and uploads its DMG, `.sha256` and CLI tarball as a workflow artifact
(`dmg-macos-arm64`, `dmg-macos-x86_64`). The `publish` job needs both. It downloads their artifacts, makes
`release.json`, `SHA256SUMS` and its signature for all platforms at once
(`.github/scripts/release-assets.sh`), uploads everything to a draft release (reusing a draft a failed run
left), checks the draft and publishes it. It is the only job with `contents: write`. If either build fails
or gets no runner, nothing is published. A Linux or Windows build joins as a matrix entry or a job
beside it listed in `publish`'s `needs`, and as a platform in that job's `PLATFORMS`.

*What each release holds*, below, lists the files. The website links to the unversioned arm64 copy through
`https://github.com/OpenThrottle/apex/releases/latest/download/OpenThrottle-macos-arm64.dmg`, so keep the
name.

**Published releases are immutable: no file can be added or replaced afterwards.** Before publishing,
the workflow downloads the draft again and checks that every file is present, matches its checksum and the
signature, and that the unversioned DMG is the versioned one, and does not publish otherwise. If you publish a draft by hand, make the
same checks first.

### When a workflow changed on main during a release

The `publish` job can fail with `HTTP 403: Resource not accessible by integration` when a file in
`.github/workflows/` changed on main after the commit being released. GitHub wants the `workflows`
permission to create or edit a release whose target commit adds or modifies workflow files relative to
the default branch, and `GITHUB_TOKEN` can never have it
([Create a release and Update a release](https://docs.github.com/en/rest/releases/releases)). It
happened on `gh release create` (run 51266808710, 2026-12-23) and on `gh release edit` of a leftover
draft (run 52013493819, 2026-12-26).

GitHub does not refuse every such release: v0.1.5, v0.1.11, v0.1.12 and v0.1.22 were made while main's workflow
files differed, and what sets them apart is not known. So the job tries, and on a refusal
`.github/scripts/release-write.sh` compares the workflow files with main's and names the changed ones.

- **What to do:** usually nothing. The merge that changed the workflow has a Release run of its own,
  waiting behind the failed one, and that run releases both changes and reuses any draft left behind.
  If no Release run is queued or running, start one:
  `gh workflow run release.yml --ref main -f build_only=false`. Otherwise the daily check does.
- **What does not help:** re-running the failed job, which releases the same commit again.
- **A hand-pushed tag** refused this way needs a new tag on main's head.

## Secrets (repository settings, Actions)

| Secret | Needs membership | What |
| --- | --- | --- |
| `APPLE_SIGNING_IDENTITY` | yes | Full name of the Developer ID Application certificate, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_CERTIFICATE_P12_BASE64` | yes | `base64 -i cert.p12` of the Developer ID Application certificate and private key (add the Apple Distribution one too for iOS) |
| `APPLE_CERTIFICATE_PASSWORD` | yes | The password the `.p12` was exported with |
| `APPLE_API_KEY_ID` | yes | App Store Connect API key id (Users and Access, Integrations, Team Keys) |
| `APPLE_API_ISSUER` | yes | The issuer UUID on that same page |
| `APPLE_API_KEY_P8` | yes | The full text of `AuthKey_<id>.p8` (downloadable once). Used for notarization and the TestFlight upload |
| `IOS_PROVISIONING_PROFILE_BASE64` | yes | `base64 -i profile.mobileprovision`, an App Store distribution profile for `ai.openthrottle.apex.dioxus`. The iOS step is skipped while this is unset |
| `IOS_SIGNING_IDENTITY` | yes | e.g. `Apple Distribution: Name (TEAMID)` |
| `OT_UPDATE_SIGNING_KEY` | no | The text of the minisign secret key that signs `SHA256SUMS` (see "Update signing key"). A release fails without it |
| `HOMEBREW_TAP_TOKEN` | no | A fine-grained GitHub token for `OpenThrottle/homebrew-tap` only, with Contents read and write. It expires: renew it, or cask updates stop |

The API key needs the App Manager role or higher for TestFlight uploads. Register the bundle id
`ai.openthrottle.apex.dioxus` and create the app record in App Store Connect once, by hand.

## Tracks, promotion and the update signing key

### Tracks

Every merge to main is published as a **prerelease**: that is the **Nightly** track. A release is
**Stable** once someone promotes it. Nightly builds are stamped `OT_TRACK=nightly` (with `OT_VERSION`),
but promotion does not rebuild: a promoted build is the same binaries, so its stamp still says
`nightly`. **The updater decides by the feed, not by the stamp**: a release is Stable if GitHub lists it
as a non-prerelease, and an install follows the track its user chose in settings. Treat the stamped
track as the track the build was made on, nothing more. `release.json`'s `track` is stamped the same way.

Only the binaries in `applications/` read `OT_VERSION` and `OT_TRACK`, and pass them to
`ot_api::version::stamp` first thing in `main`: a library that read them would be rebuilt, with everything
above it, on every release. `package-dioxus` fails when a packaged `otd`, `ot` or `ot-mcp` does not report
`OT_VERSION`.

### Promote a release

```bash
gh workflow run promote.yml -f tag=v0.1.7
```

`promote.yml` checks the release is published and has both DMGs, `release.json`, `SHA256SUMS` and
`SHA256SUMS.sig`, clears the prerelease flag and marks it latest, then calls `homebrew.yml`, which bumps
the cask (the cask only ever sees Stable releases: `homebrew.yml` skips prereleases). Promoting by hand
on the Releases page also works: `homebrew.yml` runs on the `released` event.

### What each release holds

For each of `macos-arm64` and `macos-x86_64`: the DMG (`OpenThrottle-<v>-macos-<arch>.dmg`), its `.sha256`,
and `ot-cli-<v>-macos-<arch>.tar.gz` (`otd`, `ot` and `ot-mcp`). Once per release: the unversioned copy of
the arm64 DMG (`OpenThrottle-macos-arm64.dmg`), `release.json` (version,
track, notes, and each platform's asset names and sizes), `SHA256SUMS` (over the DMGs, tarballs and
`release.json`), `SHA256SUMS.sig`, a minisign signature of `SHA256SUMS`, and `install.sh` and
`install.ps1`. `.github/scripts/release-assets.sh`
makes them. To check a release against the committed key:

```bash
gh release download v0.1.7 --dir /tmp/rel && .github/scripts/verify-release.sh /tmp/rel   # needs minisign
```

### Update signing key

The public key is `keys/update.pub`; the updater compiles it in. The private half is the
repository secret `OT_UPDATE_SIGNING_KEY`, the full text of a minisign secret key file made without a
password. **Setting the secret is a manual step:**

```bash
minisign -G -W -p keys/update.pub -s update.key    # -f to replace an existing pair
gh secret set OT_UPDATE_SIGNING_KEY < update.key && shred -u update.key   # rm -P on macOS
```

**Rotation:** an updater only trusts the key it was built with, so rotate in two releases. Release N
ships the new public key in the app (still signed with the old key). Once the installs have updated to
N, change the secret to the new key and commit the matching `update.pub`; releases signed with the new
key then verify. The key is a minisign 2 (SLH-DSA) key, which minisign before 2.0 cannot read
(`Unsupported signature algorithm`), and Ubuntu packages 0.12: the `publish` job installs a pinned
minisign 2 with `.github/scripts/install-minisign.sh`. If the key leaks, do the same at once and tell users to update by hand, since an
attacker holding the old key can sign for installs that still trust it.

## One-line install

`scripts/install/install.sh` (macOS and Linux) and `install.ps1` (Windows) are attached to every
release, so these always run the newest Stable release's copy:

```bash
curl -fsSL https://github.com/OpenThrottle/apex/releases/latest/download/install.sh | sh
curl -fsSL https://github.com/OpenThrottle/apex/releases/latest/download/install.sh | sh -s -- --nightly
```

```powershell
irm https://github.com/OpenThrottle/apex/releases/latest/download/install.ps1 | iex
```

The script reads the releases feed for the track (`--nightly`, else Stable), downloads
`ot-cli-<v>-<os>-<arch>.tar.gz`, checks it against `SHA256SUMS` (and the signature, when a minisign
2.0 or later is on PATH) and installs `otd`, `ot` and `ot-mcp` into `~/.local/bin`, or `<prefix>/bin`
with `--prefix`. It writes `~/.openthrottle/apex/install-method`, so `otd` updates the install itself.
`--uninstall` (with the same `--prefix`) removes the binaries and the marker, never your data. As root
it needs `--prefix`. Only macOS (arm64 and Intel) has a tarball today: elsewhere the script says so and installs
nothing. The scripts embed `keys/update.pub`, so a key rotation changes them too.
`cargo nextest run --workspace -E 'package(xtask)'` runs `install.sh` against a fake release
(`OT_INSTALL_RELEASE_DIR`).

## How an install updates

`otd` owns updates (crate `ot-update` reads and checks the feed; `ot-service`'s `updates.rs` drives it).
Settings `updates.track` (`stable`, the default, or `nightly`) and `updates.checkAutomatically` (on) choose
what it follows. It checks 20 s after it starts and every 6 hours, from the GitHub Releases feed, and
downloads in the background once a newer release is on the track. `updates.status` reads where it stands,
`updates.subscribe` follows it, `updates.check` reads the feed now (`ot update`, `--track` to switch;
an explicit track also offers an older release, Nightly to Stable) and `updates.apply` installs
(`ot update apply`). The states are `UpToDate`, `Available`, `Downloading`, `Ready`, `Installing` and
`Failed`. Applying waits for the commands of automations that are running (not for one that waits on a question): the state
is `Installing` with `waitingFor` naming the automations, and no other command starts until it is done. "Install now anyway"
in the app, or `ot update apply --now`, stops them instead. The download's SHA-256 and the signature on `SHA256SUMS` are checked before it is kept.

How an install was made (`system.info`'s `installMethod`) decides what apply does:

| Install | Apply |
| --- | --- |
| `dmg` (macOS) | Mounts the DMG, checks the new `OpenThrottle.app` with `codesign --verify --deep --strict` and that its Team ID is the running bundle's, copies it beside the installed one as `.OpenThrottle.app.update`, then starts `ot update finish` detached |
| `homebrew` | Runs `brew upgrade --cask openthrottle` (found on otd's PATH), its output as the progress line, then the helper reopens the app |
| `script` | Unpacks the CLI tarball and has the helper replace `otd`, `ot` and `ot-mcp` in place |
| winget, Scoop, Nix, a Linux package | `Failed`: "Updated by <manager>: run <command>". No file is touched |
| a source build, anything else | `Failed`; nothing is touched |

Before otd quits it refuses new chat turns and plan runs ("installing an update"). Turns that are running are
left `Running`: the next otd start settles them Interrupted and continues each in its own session
(`chat.continueAfterRestart`), and a plan run stops at the safe point it already resumes from.

`ot update finish` is a copy of `ot` (`<data>/updates/ot-finish`), so it survives the swap. It waits for otd to
exit, asks the app to quit, renames the installed bundle to `.OpenThrottle.app.old` and the staged one into
place, opens the app (which re-registers the login item when it sees its bundle was replaced, see the launch
constraint note in `xtask/src/package.rs`) and waits up to 60 s for the new otd to answer with the new
version. If it does not, or the rename fails part way, it puts the old bundle back and opens it. The old one
is deleted only after the new otd answers.

## Homebrew

The cask lives in [OpenThrottle/homebrew-tap](https://github.com/OpenThrottle/homebrew-tap). Publishing
a GitHub release updates the cask through `.github/workflows/homebrew.yml`. The release workflow calls
it as a reusable workflow (`workflow_call`, with the tag and `HOMEBREW_TAP_TOKEN`), because publishing
with `GITHUB_TOKEN` does not fire `release: published`. It still runs on that event, for a release a
person publishes by hand. The `cask` job runs on `ubuntu-latest`, so a macOS runner shortage cannot lose
a cask update. It downloads the arm64 and x86_64 DMGs, checks each SHA-256 against its `.sha256` asset, then
pushes the new version and both checksums to `Casks/openthrottle.rb` (`.github/scripts/bump-cask.sh`). The cask
picks the DMG for the Mac it runs on. It does not check notarization: the release workflow's
`desktop` job ran `cargo xtask package-dioxus --require-notarized` before publishing, and the checksums pin
the cask to those DMGs. For a release a person publishes by hand (the `release: published` event) that
guarantee does not hold, so a `notarized` job on `macos-26` runs only for that event, checks the
notarization ticket (`stapler validate`) and that Gatekeeper accepts each DMG (`spctl`), and `cask` waits
for it. Creating the draft does nothing, since a draft cannot be downloaded.

- A release marked as a prerelease (every Nightly) is skipped until `promote.yml` promotes it. Any other tag must be exactly `v<major>.<minor>.<patch>`.
- A release without both DMGs (before v0.1.21) fails here, and `promote.yml` refuses it.
- A cask that already has a newer version is left alone, so an old release published late is harmless.
- While the tap has no cask, the run ends with a warning that gives the version and checksums to add.
- If the run fails, fix the cause and re-run it from the Actions tab; it is safe to repeat. To run it
  by hand for a tag, use `workflow_dispatch` with the tag (`gh workflow run homebrew.yml --ref main -f tag=vX.Y.Z`).
  A tag given this way is always processed, even if its release is marked as a prerelease.

## Running the steps locally

```bash
cargo xtask local-signing                    # once per Mac: a signing identity for local builds
cargo xtask package-dioxus --version 0.1.0   # APPLE_SIGNING_IDENTITY, else Apple Development, else the local identity, else ad hoc
cargo xtask package-dioxus-mobile            # the device app; signed into an IPA only with credentials
cargo xtask package-dioxus-mobile --upload   # and to TestFlight (needs the API key variables)
```

Outputs land in `target.noindex/package/dioxus-macos/` (`OpenThrottle.app`, `OpenThrottle-<version>-macos-<arch>.dmg`)
and `target.noindex/package/dioxus-ios/`. `dx` must match the `dioxus` version in `Cargo.lock`
(`cargo install dioxus-cli --version <it> --locked`, see [applications/AGENTS.md](../applications/AGENTS.md)).
`package-macos` and `package-ios` build the Beta the same way into `target.noindex/package/macos/` and
`target.noindex/package/ios/`. The commands read the same variables as the workflow: `APPLE_SIGNING_IDENTITY`;
`APPLE_API_KEY_ID`, `APPLE_API_ISSUER` plus `APPLE_API_KEY_P8` (or `APPLE_API_KEY_PATH`, a `.p8` file);
`IOS_SIGNING_IDENTITY` and `IOS_PROVISIONING_PROFILE` (a path). Notarization needs a real identity.
A Developer ID build uses `native/apple/OpenThrottle.entitlements`: hardened runtime, no exceptions.

### A Developer ID build on this Mac

The packaging commands never pick a Developer ID identity on their own: set the variable for the
build (or export it from the shell profile) once the certificate is in the login keychain.

```bash
security find-identity -v -p codesigning     # the "Developer ID Application: Name (TEAMID)" line
APPLE_SIGNING_IDENTITY="Developer ID Application: Name (TEAMID)" cargo xtask package-dioxus --version 0.1.0
```

Every Mach-O in the bundle (`ot-app`, `otd`, `ot`, `ot-mcp`) is signed with the hardened runtime and
a secure timestamp, and the DMG is signed too. Check it with:

```bash
codesign -dvvv target.noindex/package/dioxus-macos/OpenThrottle.app 2>&1 | grep -E 'flags|TeamIdentifier'
codesign -dvvv target.noindex/package/dioxus-macos/OpenThrottle.app/Contents/MacOS/otd 2>&1 | grep -E 'flags|TeamIdentifier'
spctl -a -vv -t exec target.noindex/package/dioxus-macos/OpenThrottle.app   # accepted, source=Developer ID
```

Each should show `flags=0x10000(runtime)` and `TeamIdentifier=<TEAMID>`. Only the app carries an
entitlement (`com.apple.security.device.audio-input`, for dictation). `otd` needs none under the
hardened runtime: its PTY shells and agent CLIs are programs of their own, it loads no
library of its own, and it needs no JIT. With a team id, the login item's launch constraint (`LWCR`
in `launchctl print gui/$(id -u)/ai.openthrottle.otd`) is the team and signing identifier, so an
update's `otd` starts at once. `cargo xtask daemon-repro` checks that against a copy of the app with
its own login item; it signs with the same variable. Without `APPLE_API_KEY_*` the DMG is signed but
not notarized, which is fine on the Mac that built it.

Do not run the bundle's `ot-app` outside the bundle: its signature binds the bundle's `Info.plist`,
and under the hardened runtime a copy elsewhere is killed at launch (`SIGKILL`, exit 137).

### Keeping privacy grants across local builds

macOS ties a privacy grant (Screen Recording, Accessibility, Microphone) to an app's signature. An
ad-hoc build is known only by its hash, so each rebuild is a new app: System Settings still shows the
switch on, and the app is asked again. `cargo xtask local-signing` fixes that, once per Mac. It makes a
self-signed certificate, `OpenThrottle Local Signing`, in its own keychain under
`~/.openthrottle/signing/` (beside the password that unlocks it, so signing never prompts; the login
keychain is untouched). `package-dioxus` and `package-macos` sign with it whenever
`APPLE_SIGNING_IDENTITY` is unset and no Apple Development identity is in the keychains, and macOS
then knows the app by bundle id and certificate.

An Apple Development certificate (a free Apple account gives one, through Xcode › Settings ›
Accounts) is better still, and the packaging commands pick it before the local identity: it has a
team id. SMAppService constrains the login item's program by what it was registered with. With a
team id that is the team and signing identifier, which every build meets. Without one (local, ad
hoc) it is `otd`'s cdhash, and re-registering after an update keeps the old record, so the kernel
kills the new `otd` at launch (`otd-*.ips` in `~/Library/Logs/DiagnosticReports`, namespace
`CODESIGNING`, "Launch Constraint Violation") until launchd drops the record and the app registers
again, a second or two later. `launchctl print gui/$(id -u)/ai.openthrottle.otd` shows the
constraint under `LWCR`: `cdhash` or `team-identifier`. The first build signed with a team id still
meets the old cdhash record once.

The first build signed this way is new to macOS too. Clear the old grant, open the app and approve
once:

```bash
tccutil reset ScreenCapture ai.openthrottle.apex.dioxus
```

`tccutil reset` only deletes the entry; it neither prompts nor grants. Grant afterwards with Reset and
ask in OpenThrottle > Settings > Permissions (approve the macOS prompt), or switch OpenThrottle on in
System Settings > Privacy & Security > Screen & System Audio Recording. otd checks in a new process
each time, so it sees the grant while it runs. If `ot doctor` still warns, restart otd as a fallback:
quitting the app does not stop it. This interrupts running loops and chats.

```bash
launchctl kickstart -k gui/$(id -u)/ai.openthrottle.otd
```

A locally signed build is no more distributable than an ad-hoc one: no hardened runtime, no
notarization. `APPLE_SIGNING_IDENTITY=-` forces an ad-hoc build. Deleting `~/.openthrottle/signing/`
and running the command again makes a new certificate, which resets every grant.

The Rust targets must be installed: `rustup target add aarch64-apple-ios`.

## Deploying the relay

The relay (`applications/relay`, plan 01a2a1cb R2) is a Cloudflare Worker with two Durable Objects per
account: `Account` for remote access and `Mailbox` for webhooks. Deploying it is your step: nothing in CI
or the gate runs it, and the gate does not need the wasm target or Node. It holds no secret and no key
that can read the traffic it carries (see [remote-access.md](remote-access.md)).

The steps, trying it locally, rolling back and upgrading its tools are in
[relay.md](relay.md#deploying-the-users-step-never-a-loops).

Deploy prints the Worker's address; in the app, **Settings › Paired devices › Reach this Mac from anywhere**, set the
relay address to `wss://<that host>` and turn it on. To check it from a shell:

```bash
curl -i https://<that host>/c/0123456789abcdef0123456789abcdef   # 426: a WebSocket upgrade is needed
```

Cloudflare's free plan limits Durable Object requests; the relay caps each account at 16 streams, 60 new
streams a minute and 2 GiB a day, and drops an account unseen for 30 days (an alarm clears its storage).
While it is down or rolled back, the devices fall back to their other routes.

## Known gaps

- **The app icon is a placeholder, and the TestFlight upload is unverified.** The build compiles
  `native/apple/Assets.xcassets` with `xcrun actool` into `Assets.car` and merges the icon keys
  (`CFBundleIconName`, `CFBundleIcons`) into the Info.plist, so no Xcode project is needed for that. Not
  yet checked: a real App Store Connect validation of the `dx`-built bundle. If it rejects something
  `actool` cannot fix, generate an Xcode project (XcodeGen or Tuist) for the iOS archive only.
- iOS `altool --upload-app` is the upload path; Apple has deprecated it in favour of `iTMSTransporter`,
  but it still accepts API keys.
- The Intel DMG has not been installed and opened on an Intel Mac yet.
- The release workflow's iOS and TestFlight step has never run: the iOS secrets are not set.
- In-app updates are built for macOS DMG, Homebrew and script installs. Not yet run against a real
  Nightly-to-Nightly release; the Settings page for the track and the app's Update button are separate tasks.
