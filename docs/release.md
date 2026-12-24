# Releasing apex on macOS and iOS

ADR-19 sets the shape: macOS ships as a notarized Developer ID DMG, iOS through TestFlight, no App
Store. Since 2026-12-07 (plan 9be2c046, overriding ADR-22) both ship the Dioxus
app as **OpenThrottle**; the frozen SwiftUI app ships as **OpenThrottle Beta**, a window with no daemon of
its own. In-app updates are not built yet. `.github/workflows/release.yml` releases only OpenThrottle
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

**Every merge to main that touches code publishes a patch release.** Nothing is run by hand.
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
  release takes about 55 minutes (measured 2026-12-23, warm cache), so expect it to trail the merge.
- **A minor or major release:** push the tag by hand, from the commit to release.

  ```bash
  git tag v0.2.0 && git push origin v0.2.0     # vX.Y.0 is a minor release, vX.0.0 a major one
  ```

  The workflow uses that tag as it is. A main push for a commit that already carries a `v*` tag
  makes no second release. Later merges bump the patch from the new tag (`v0.2.1`).
- **Manual run:** the Actions tab can start the workflow (`workflow_dispatch`). It is a dry run
  by default (`build_only` true, below). With `-f build_only=false` it releases, only from `main` or
  a `v*` tag: a run on `main` behaves like a main push and one on a tag like a pushed tag. On any
  other branch the `version` job sets no version, so the `desktop` and `homebrew` jobs are skipped
  and nothing is published. The `runner` input picks the arm64 image (`macos-26` by default, or
  `macos-15`); the Intel build always runs on `macos-26-intel`:

  ```bash
  gh workflow run release.yml --ref main -f build_only=false -f runner=macos-15
  ```

  A release builds the arm64 and Intel DMGs in parallel (`desktop` matrix, fail-fast off), the
  `publish` job (the only one with `contents: write`) needs both, writes `SHA256SUMS` and publishes
  the release; `ios` runs beside them and never blocks it.

### A build-only run (the default manual run)

To measure a change to the release build before it merges, start a build-only run on its branch:

```bash
gh workflow run release.yml --ref <branch> -f build_only=true    # the default; add -f runner=macos-15 for the fallback image
```

It works on any ref, `main` included, and publishes nothing. The `version` job sets the placeholder
version `v0.0.0-build-<run number>` (no release ever uses it: only `vX.Y.Z` tags count) and
`publish=false`. The `desktop` jobs build, sign and notarize both DMGs with
`cargo xtask package-dioxus --require-notarized`, as a release does, and keep them as workflow
artifacts (`dmg-macos-arm64`, `dmg-macos-x86_64`, 7 days) and skip the `ios`, `publish` and `homebrew` jobs. The run is named
`Release build-only <branch> (<image>)`, and `release-retry.yml` never retries or counts it, even
when no runner picks it up: start it again by hand. It has a concurrency group of its own per ref,
so it never queues behind a release or replaces a waiting one. Its build cache is saved under the
branch, so a second build-only run on the branch measures a warm build of that branch.

### Build timings

Every run of the release workflow, a build-only one too, sets `OT_CARGO_TIMINGS=1` for the package
step, so the helper build in `cargo xtask package-dioxus` (`otd`, `ot`, `ot-mcp`) runs with
`cargo build --timings`. Its reports are uploaded as the artifact `cargo-timings-<run id>-<attempt>`
(kept 14 days, uploaded even when the step fails) and then deleted, so they never reach the build
cache. Open `cargo-timing.html` in it for each unit's compile time and what ran in parallel:

```bash
gh run download <run id> -n cargo-timings-<run id>-1 -D /tmp/timings && open /tmp/timings/cargo-timing.html
```

`dx bundle`'s own build is not in it. Locally, `OT_CARGO_TIMINGS=1 cargo xtask package-dioxus` does
the same, into `target.noindex/cargo-timings/`.

### When no macOS runner is free

GitHub cancels a job that no hosted runner picks up within 15 minutes ("The job was not acquired by
Runner of type hosted even after multiple attempts"), and macOS arm64 runners are often short.
Rerunning the same run seldom helps: one commit's run failed this way four times in a row.
`.github/workflows/release-retry.yml` handles it without anyone stepping in:

- **Retry.** When a Release run on main ends with its `macos` job cancelled for want of a runner,
  the watcher waits five minutes and dispatches `release.yml` on main again. Retries alternate
  images, starting with the fallback: `macos-15`, `macos-26`, `macos-15`. Each is named
  `Release retry <n> (<image>)` in the Actions list, which is also how the watcher counts them.
  A build-only run (above) is never retried, counted or followed: the watcher starts for it,
  logs that it publishes nothing and stops.
- **One job follows every retry.** GitHub creates no `workflow_run` event for a run that
  `GITHUB_TOKEN` dispatched, so a retry cannot bring the watcher back; the `workflow_run` trigger
  only starts the chain for a push run. The one watcher job (`.github/scripts/release-follow.sh`)
  finds the run it dispatched (by its name and commit; a by-hand run in the same minute has another name), polls it until it completes, and then
  stops when it succeeded, when its `macos` job had a runner (a real build failure), when main moved
  on or the commit got a tag. When no runner picked it up again, it pauses, checks main again and
  dispatches the next retry. The job's 4-hour timeout covers three rounds of 15 minutes queued and
  a 5-minute pause, then one full build; one run is followed for at most 150 minutes.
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
  fails when no Xcode with the macOS and iOS 26 SDKs is installed. Intel images are no fallback: the
  DMG is built for the runner's architecture. Each image keeps its own build cache. Xcode 26's
  `actool` crashes compiling `AppIcon.icon` on a macOS 15 host (it needs frameworks only macOS 26
  has), so there `package-dioxus` copies the committed `applications/app/assets/AppIcon.compiled/`
  (`Assets.car`, `AppIcon.icns`, `icon-info.plist`) instead and prints
  `app icon: prebuilt copy (host macOS 15.x, actool needs 26)`. On macOS 26 or later it still runs
  `actool`. A copy that does not match `AppIcon.icon` fails the step before signing: after editing the
  icon, run `cargo xtask app-icon` on a macOS 26 Mac and commit the result (`cargo xtask app-icon --check`,
  part of the gate, needs no `actool`).

A release made by the workflow does not push a tag: a tag or release made with `GITHUB_TOKEN`
starts no other workflow. It builds first, then `gh release create vX.Y.Z --target $GITHUB_SHA`
creates the tag at the built commit, and the last job calls `homebrew.yml` itself. If a ruleset
restricts creating `v*` tags, the token that creates the release needs a bypass.

The run imports the certificate into a temporary keychain, installs `dx` at the `dioxus` version in
`Cargo.lock`, runs `cargo xtask package-dioxus --require-notarized` (bundle, add the daemon, sign
with the hardened runtime, DMG, notarize, staple, SHA-256), uploads the assets to a draft release
(reusing a draft a failed run left), and, when the iOS profile secret exists, runs
`cargo xtask package-dioxus-mobile --upload`, which signs the IPA and uploads it to TestFlight.
Only then does it check the assets and publish, so a TestFlight failure leaves a draft and holds
back the release. The tag becomes the bundle version (`v1.2.3-rc.1` becomes `1.2.3`); the run
number becomes the build number.

`--require-notarized` fails before the build when `APPLE_SIGNING_IDENTITY` or a notary credential is
missing, and after it unless the DMG is stapled and Gatekeeper accepts it, so a DMG that is not
notarized never reaches a release. The DMG cannot be downloaded without signing in to GitHub until
the draft is published. Check a download with `shasum -a 256 -c OpenThrottle-<version>-macos-<arch>.dmg.sha256`.

### The publish job

The `desktop` matrix jobs only build: each uploads its DMG and `.sha256` as a workflow artifact
(`dmg-macos-arm64`, `dmg-macos-x86_64`). The `publish` job needs every desktop job, downloads their
artifacts, checks all the files, writes `SHA256SUMS`, uploads everything to a draft release (reusing a
draft a failed run left) and publishes it. It is the only job with `contents: write`. If either DMG fails
to build, nothing is published. A Linux or Windows job joins by adding a matrix entry or a sibling job
and listing it in `publish`'s `needs`. `homebrew` needs `publish`.

A release carries these assets:

- `OpenThrottle-<version>-macos-arm64.dmg` and `OpenThrottle-<version>-macos-x86_64.dmg`, the versioned
  DMGs (the Homebrew cask reads only the arm64 one for now);
- `OpenThrottle-<version>-macos-arm64.dmg.sha256` and `OpenThrottle-<version>-macos-x86_64.dmg.sha256`,
  their checksums;
- `SHA256SUMS`, the checksums of both DMGs in one file;
- `OpenThrottle-macos-arm64.dmg`, the same DMG under an unversioned name. The website links to it through
  `https://github.com/OpenThrottle/apex/releases/latest/download/OpenThrottle-macos-arm64.dmg`, so keep the
  name.

**Published releases are immutable: no file can be added or replaced afterwards.** Before publishing,
the workflow checks that every file above is present and that the unversioned DMG has the same
SHA-256 as the versioned one, and does not publish otherwise. If you publish a draft by hand, make the
same checks first.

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
| `HOMEBREW_TAP_TOKEN` | no | A fine-grained GitHub token for `OpenThrottle/homebrew-tap` only, with Contents read and write. It expires: renew it, or cask updates stop |

The API key needs the App Manager role or higher for TestFlight uploads. Register the bundle id
`ai.openthrottle.apex.dioxus` and create the app record in App Store Connect once, by hand.

## Homebrew

The cask lives in [OpenThrottle/homebrew-tap](https://github.com/OpenThrottle/homebrew-tap). Publishing
a GitHub release updates the cask through `.github/workflows/homebrew.yml`. The release workflow calls
it as a reusable workflow (`workflow_call`, with the tag and `HOMEBREW_TAP_TOKEN`), because publishing
with `GITHUB_TOKEN` does not fire `release: published`. It still runs on that event, for a release a
person publishes by hand. The `cask` job runs on `ubuntu-latest`, so a macOS runner shortage cannot lose
a cask update. It downloads the DMG, checks its SHA-256 against the `.sha256` asset, then pushes the new
version and checksum to `Casks/openthrottle.rb`. It does not check notarization: the release workflow's
`macos` job ran `cargo xtask package-dioxus --require-notarized` before publishing, and the checksum pins
the cask to that DMG. For a release a person publishes by hand (the `release: published` event) that
guarantee does not hold, so a `notarized` job on `macos-26` runs only for that event, checks the
notarization ticket (`stapler validate`) and that Gatekeeper accepts the DMG (`spctl`), and `cask` waits
for it. Creating the draft does nothing, since a draft cannot be downloaded.

- A release marked as a prerelease is skipped. Any other tag must be exactly `v<major>.<minor>.<patch>`.
- A cask that already has a newer version is left alone, so an old release published late is harmless.
- While the tap has no cask, the run ends with a warning that gives the version and checksum to add.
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

Outputs land in `target.noindex/package/dioxus-macos/` (`OpenThrottle.app`, `OpenThrottle-<version>-macos-arm64.dmg`)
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
System Settings > Privacy & Security > Screen & System Audio Recording. Then, if `ot doctor` still
warns, restart otd: quitting the app does not stop it, and it may keep its earlier answer until it
restarts. This interrupts running loops and chats.

```bash
launchctl kickstart -k gui/$(id -u)/ai.openthrottle.otd
```

A locally signed build is no more distributable than an ad-hoc one: no hardened runtime, no
notarization. `APPLE_SIGNING_IDENTITY=-` forces an ad-hoc build. Deleting `~/.openthrottle/signing/`
and running the command again makes a new certificate, which resets every grant.

The Rust targets must be installed: `rustup target add aarch64-apple-ios`.

## Deploying the relay

The relay (`applications/relay`, plan 01a2a1cb R2) is a Cloudflare Worker with one Durable Object per
account. Deploying it is your step: nothing in CI or the gate runs it, and the gate does not need the
wasm target or `wrangler`. It holds no secret and no key that can read the traffic it carries (see
[remote-access.md](remote-access.md)).

```bash
rustup target add wasm32-unknown-unknown       # once
npm i -g wrangler && wrangler login            # once; wrangler is the only Node tool, and only here
cd applications/relay
wrangler dev                                   # try it on http://127.0.0.1:8787 (ws:// works to loopback)
wrangler deploy                                # builds with worker-build, then publishes
```

`wrangler.toml` binds the `ACCOUNT` Durable Object class (SQLite-backed, migration `v1`). Deploy
prints the Worker's address; in the app, **Settings › Devices › Reach this Mac from anywhere**, set the
relay address to `wss://<that host>` and turn it on. To check it from a shell:

```bash
curl -i https://<that host>/c/0123456789abcdef0123456789abcdef   # 426: a WebSocket upgrade is needed
```

Cloudflare's free plan limits Durable Object requests; the relay caps each account at 16 streams, 60 new
streams a minute and 2 GiB a day, and drops an account unseen for 30 days (an alarm clears its storage).
Rolling back is `wrangler rollback`; the devices fall back to their other routes meanwhile.

## Known gaps

- **The app icon is a placeholder, and the TestFlight upload is unverified.** The build compiles
  `native/apple/Assets.xcassets` with `xcrun actool` into `Assets.car` and merges the icon keys
  (`CFBundleIconName`, `CFBundleIcons`) into the Info.plist, so no Xcode project is needed for that. Not
  yet checked: a real App Store Connect validation of the `dx`-built bundle. If it rejects something
  `actool` cannot fix, generate an Xcode project (XcodeGen or Tuist) for the iOS archive only.
- iOS `altool --upload-app` is the upload path; Apple has deprecated it in favour of `iTMSTransporter`,
  but it still accepts API keys.
- No Intel build has run yet: the `macos-26-intel` runner label, and an install and first launch of
  each DMG on its own architecture, are still to be checked.
- `homebrew.yml` reads only the arm64 DMG, so the cask is Apple silicon only until plan e3392854
  covers Intel.
- The release workflow's iOS and TestFlight step has never run: the iOS secrets are not set.
- No in-app updates (ADR-19: after the first release).
