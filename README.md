# apex

OpenThrottle, rebuilt Rust-native: a local daemon (`otd`) that owns your plans, tasks and agent runs in
one SQLite file, with native macOS and iOS apps, a CLI (`ot`) and an MCP server (`ot-mcp`) as thin
clients over a typed JSON-RPC API.

**Status:** skeleton. The workspace, guardrails and CI exist; features arrive through OT plan
`9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`. The foundational decisions are in
[docs/decisions/](docs/decisions/README.md); later ones live in the OT plans they were made for.

## Getting started

```bash
cargo xtask install-hooks
bash skills/ot-skill-sync/scripts/sync.sh
cargo check --workspace
cargo xtask ci        # the whole local gate
```

CI is paused while the workspace is brought up locally, so `cargo xtask ci` is the only gate for now.

## Running the applications

Every client talks to `otd`, so start the daemon first. By default it keeps its data in
`~/.openthrottle/apex/` (`otd.db`, `otd.sock`, `logs/`); `--db` and `--socket` (or `OTD_DB` and
`OTD_SOCKET`) point it elsewhere. `otd --help` lists the rest.

```bash
cargo run -p otd                      # the daemon, in the foreground
cargo run -p ot -- daemon start       # or in the background; `daemon stop` / `daemon status`
cargo run -p ot -- doctor             # daemon health, schema, model cache, logs, agent CLIs and logins
```

`ot doctor` ends with an `agents:` section, one line per agent CLI the daemon can run (`claude`, `codex`,
`antigravity`, `cursor`, `grok`, `opencode`, `copilot`, `pi`, `goose`, `cline`, `hermes`): the version and the login a run would bill, such as `codex  codex-cli 0.172.0  logged in
(subscription)`, or, for a CLI that is not installed or logged out, the command that fixes it. A failed
probe reads `login status unknown` and never fails the check; `--json` carries the same list as `agents`.
The CLIs are found on `PATH`, or by `OT_CLAUDE_BIN`, `OT_CODEX_BIN`, `OT_AGY_BIN`, `OT_CURSOR_BIN`, `OT_GROK_BIN`, `OT_OPENCODE_BIN`, `OT_COPILOT_BIN`, `OT_PI_BIN`, `OT_GOOSE_BIN`, `OT_CLINE_BIN` and `OT_HERMES_BIN`.

`ot` (the CLI) also handles agent hooks (`ot hook <event>`), phone pairing (`ot phone-access on`,
`ot pair`) and the v1 import (`ot import v1`). `ot-mcp` is the MCP server over stdio: build it with
`cargo build --release -p ot-mcp` and register `target.noindex/release/ot-mcp` with your agent, as
[applications/mcp/README.md](applications/mcp/README.md) describes.

Coming from another tool? Two imports run only when you run them, never on their own:
`ot import vibe-kanban <export.zip>` turns a Vibe Kanban export into projects, plans and tasks, and
`ot import claude-history` reads `~/.claude/projects` (read-only) into chats, so past Claude Code
sessions are searchable. Both skip what they already imported and print counts; `--help` has the rules.

### The apps

The apps show demo data unless `OT_SOURCE` says otherwise: `daemon` for the local `otd`, `remote` for a
paired daemon over TCP+TLS ([docs/remote-access.md](docs/remote-access.md)).

An agent can read pages you are signed in to through a browser profile of its own, turned on per
thread, or for a repository's loop runs with `.openthrottle/browser.json`
([docs/browser.md](docs/browser.md)).

**OpenThrottle (Dioxus, `ot-app`): macOS, iOS, Linux and Windows.** The app being built. Linux needs
the WebKitGTK packages listed in [applications/AGENTS.md](applications/AGENTS.md); bundles and
`dx serve` need the `dioxus-cli` version pinned there.

```bash
OT_SOURCE=daemon cargo run -p ot-app               # a dev build against the local daemon
cargo xtask package-dioxus                         # macOS: OpenThrottle.app (+ otd, ot, ot-mcp) and a DMG
cargo xtask package-dioxus-mobile --simulator      # iPhone/iPad simulator, reads this Mac's daemon
xcrun simctl install booted target.noindex/package/dioxus-ios-sim/OpenThrottle.app
cargo xtask package-dioxus-mobile                  # iPhone/iPad device; pairs with the Mac at first launch
```

Packaged builds use the real daemon, not demo data. A phone pairs by pasting the code from
`ot pair --payload-only` (phone access must be on: `ot phone-access on`).

**OpenThrottle Beta (SwiftUI, `native/apple`), frozen.** Kept but no longer updated. Built with plain
`swiftc`, no Xcode project; needs Xcode's command-line tools.

```bash
cargo xtask apple-app                          # macOS → target.noindex/apple/macos/OpenThrottle Beta.app
OT_SOURCE=daemon "target.noindex/apple/macos/OpenThrottle Beta.app/Contents/MacOS/OpenThrottle"

rustup target add aarch64-apple-ios-sim        # once
cargo xtask apple-app --platform ios-sim       # → target.noindex/apple/iossim/OpenThrottle Beta.app
xcrun simctl install booted "target.noindex/apple/iossim/OpenThrottle Beta.app"
xcrun simctl launch booted ai.openthrottle.apex.swiftui
```

Add `--release` for an optimised build.

## Building releases

```bash
cargo build --release -p otd -p ot -p ot-mcp   # the binaries, into target.noindex/release/
cargo xtask package-dioxus --version 0.1.0     # OpenThrottle.app (+ daemon) and DMG in target.noindex/package/dioxus-macos/
cargo xtask package-dioxus-mobile              # iPhone/iPad app in target.noindex/package/dioxus-ios/
cargo xtask package-dioxus-mobile --simulator  # the same for the iOS simulator, in target.noindex/package/dioxus-ios-sim/
cargo xtask package-macos --version 0.1.0      # OpenThrottle Beta.app (SwiftUI, window only) + DMG
cargo xtask package-ios                        # OpenThrottle Beta for iOS in target.noindex/package/ios/
```

Packaging signs ad hoc unless signing credentials are set, which is fine locally but not
distributable. `package-ios` needs `rustup target add aarch64-apple-ios`. Signing, notarization,
TestFlight and tagging a release are in [docs/release.md](docs/release.md).

Contributor and agent guidance: [AGENTS.md](AGENTS.md).

## Mobile app

Build, sign and install the app on an iPhone or iPad:

```bash
IOS_SIGNING_IDENTITY="Apple Development: Your Name (XXXXXXXXXX)" \
    IOS_PROVISIONING_PROFILE="$HOME/Downloads/OpenThrottle_Dev.mobileprovision" \
    cargo xtask package-dioxus-mobile

xcrun devicectl list devices
xcrun devicectl device install app --device <device-id> target.noindex/package/dioxus-ios/OpenThrottle.app
```

The simulator build reads this Mac's daemon directly. To see the pairing flow there, launch the app
with `OT_SOURCE=remote` set, which overrides the source baked into the build.

## Licence

Apache-2.0 ([LICENSE.md](LICENSE.md)) plus the [EULA](LICENSE-EULA.md).
