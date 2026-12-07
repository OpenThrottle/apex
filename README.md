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
`antigravity`, `cursor`, `opencode`, `copilot`): the version and the login a run would bill, such as `codex  codex-cli 0.172.0  logged in
(subscription)`, or, for a CLI that is not installed or logged out, the command that fixes it. A failed
probe reads `login status unknown` and never fails the check; `--json` carries the same list as `agents`.
The CLIs are found on `PATH`, or by `OT_CLAUDE_BIN`, `OT_CODEX_BIN`, `OT_AGY_BIN`, `OT_CURSOR_BIN`, `OT_OPENCODE_BIN` and `OT_COPILOT_BIN`.

`ot` (the CLI) also handles agent hooks (`ot hook <event>`), phone pairing (`ot phone-access on`,
`ot pair`) and the v1 import (`ot import v1`). `ot-mcp` is the MCP server over stdio: build it with
`cargo build --release -p ot-mcp` and register `target/release/ot-mcp` with your agent, as
[applications/mcp/README.md](applications/mcp/README.md) describes.

### The apps

The apps show demo data unless `OT_SOURCE` says otherwise: `daemon` for the local `otd`, `remote` for a
paired daemon over TCP+TLS ([docs/remote-access.md](docs/remote-access.md)).

**macOS and iOS (SwiftUI, `native/apple`).** Built with plain `swiftc`, no Xcode project; needs Xcode's
command-line tools.

```bash
cargo xtask apple-app                          # macOS → target/apple/macos/OpenThrottle.app
OT_SOURCE=daemon target/apple/macos/OpenThrottle.app/Contents/MacOS/OpenThrottle

rustup target add aarch64-apple-ios-sim        # once
cargo xtask apple-app --platform ios-sim       # → target/apple/iossim/OpenThrottle.app
xcrun simctl install booted target/apple/iossim/OpenThrottle.app
xcrun simctl launch booted ai.openthrottle.apex.swiftui
```

Add `--release` for an optimised build. The iOS app opens on the pairing screen; pair it with a daemon
that has phone access on.

**Linux and Windows (Dioxus, `ot-app`).** Linux needs the WebKitGTK packages listed in
[applications/AGENTS.md](applications/AGENTS.md).

```bash
OT_SOURCE=daemon cargo run -p ot-app
```

For bundles and `dx serve`, install the `dioxus-cli` version pinned there.

## Building releases

```bash
cargo build --release -p otd -p ot -p ot-mcp   # the binaries, into target/release/
cargo xtask package-macos --version 0.1.0      # OpenThrottle.app + DMG in target/package/macos/
cargo xtask package-ios                        # device app in target/package/ios/
cargo xtask package-dioxus                     # Dioxus app bundles in target/package/dioxus-<os>/
```

Packaging signs ad hoc unless signing credentials are set, which is fine locally but not
distributable. `package-ios` needs `rustup target add aarch64-apple-ios`. Signing, notarization,
TestFlight and tagging a release are in [docs/release.md](docs/release.md).

Contributor and agent guidance: [AGENTS.md](AGENTS.md).

## Licence

Apache-2.0 ([LICENSE.md](LICENSE.md)) plus the [EULA](LICENSE-EULA.md).
