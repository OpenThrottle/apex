# OpenThrottle

A local home for your coding agents. OpenThrottle keeps your plans, tasks, chats and agent runs in one
SQLite file on your own machine, and drives the agent CLIs you already use (Claude Code, Codex and nine
others) through them: one task at a time, each in its own git worktree, until there is a pull request
to review.

This repository, `apex`, is OpenThrottle rebuilt in Rust: a daemon (`otd`) that owns the data and the
runs, with a desktop and phone app, a CLI (`ot`) and an MCP server (`ot-mcp`) as thin clients of it.
There is no account, no hosted service and no Node on your machine.

**Status: early access.** It is used every day to build itself, and the Mac app is
[released](https://github.com/OpenThrottle/apex/releases/latest). macOS is where it is developed and
released; the app also builds from source for iOS and Linux. A released iPhone companion and Windows
support are coming soon. Expect things to move.

## Install

On a Mac (Apple silicon or Intel) with macOS 14 (Sonoma) or later, with [Homebrew](https://brew.sh):

```bash
brew install --cask openthrottle/tap/openthrottle
```

This installs `OpenThrottle.app` and puts `ot` and `ot-mcp` on your PATH. Open the app once to start
the daemon, then run `ot doctor` to check it and your agent CLIs. If you already installed the app from
a DMG, quit it and add `--force` to replace it; your data stays. You can also download the DMG from the
[latest release](https://github.com/OpenThrottle/apex/releases/latest), which has a DMG for Apple
silicon (`macos-arm64`) and one for Intel (`macos-x86_64`). Updating and uninstalling are
covered in the [tap's README](https://github.com/OpenThrottle/homebrew-tap#readme).

To install only `otd`, `ot` and `ot-mcp`, without the app, into `~/.local/bin` (Macs
only today):

```bash
curl -fsSL https://github.com/OpenThrottle/apex/releases/latest/download/install.sh | sh
```

Add `-s -- --nightly` after `sh` for the newest build, `--prefix <dir>` to install into `<dir>/bin`,
or `--uninstall` to remove it. Windows will use this once a Windows build is published; until then
it installs nothing:

```powershell
irm https://github.com/OpenThrottle/apex/releases/latest/download/install.ps1 | iex
```

## What it does

- **Plans and tasks.** Write a plan, break it into tasks, and keep the decisions behind it beside it.
  Agents read and update the same plans through the MCP server.
- **Loops.** Start a plan and OpenThrottle works through its tasks with the agent you chose, in an
  isolated worktree, running your validation commands as it goes and opening a pull request at the
  end. Runs can be queued, chained, and bounded by time and cost.
- **Threads.** Chat with any installed agent in a repository or worktree, see what it changed, and
  rewind it. Permission requests from every run land in one place.
- **Automations.** Run a prompt on a schedule, on a webhook or on each new issue or pull request, with a list
  of the commands it may use. An agent can propose one on a schedule; only you can approve it. An automation can also run a command or script, with
  steps that survive a restart and questions you answer from anywhere
  ([docs/command-automations.md](docs/command-automations.md)).
- **Search.** Semantic search over plans, tasks, notes and chats, with an embedding model that runs
  locally.
- **Issues.** Read and update issues on GitHub and other forges, Linear and Jira Cloud, and link them
  to plans.
- **A browser for agents.** A separate browser profile lets an agent read pages you are signed in to,
  for the sites you allow ([docs/browser.md](docs/browser.md)).
- **SnapShots.** On a Mac, press both Shift keys in any app to put its front window in your draft: the
  picture, the app's name, the title and, if you allow it, its text
  ([docs/snapshots.md](docs/snapshots.md)).
- **Your phone.** Pair an iPhone or iPad with your Mac over your local network or Tailscale. No relay
  and no open router port ([docs/remote-access.md](docs/remote-access.md)). The released iPhone companion
  is coming soon; today you [build the app from source](#iphone-and-ipad).

## How it fits together

| Binary | What it is |
| --- | --- |
| `otd` | The daemon. Owns the SQLite file, the job runner and every agent run, and serves a typed JSON-RPC API over a Unix socket. |
| `ot-app` | The app (Dioxus): macOS, iOS and Linux, with Windows coming soon. |
| `ot` | The CLI: `ot doctor`, `ot loop`, `ot thread`, `ot pair`, `ot import` and more (`ot --help`). |
| `ot-mcp` | The MCP server, over stdio, that gives agents the plans and tasks. |

Every client talks to `otd` and none of them opens the database. The layout of the workspace is in
[AGENTS.md](AGENTS.md), and the decisions it rests on are in [docs/decisions/](docs/decisions/README.md).

## Requirements

To build from source:

- [rustup](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml` and installs itself.
- **macOS:** Xcode's command-line tools.
- **Linux:** `clang`, `mold`, and the WebKitGTK packages listed in
  [applications/AGENTS.md](applications/AGENTS.md).
- At least one agent CLI, installed and logged in (see [Agents](#agents)).
- To package an app bundle: the `dioxus-cli` version pinned in
  [applications/AGENTS.md](applications/AGENTS.md).

## Quick start from source

```bash
git clone https://github.com/OpenThrottle/apex.git && cd apex

cargo run -p ot -- daemon start       # start otd in the background
cargo run -p ot -- doctor             # check the daemon and your agent CLIs
OT_SOURCE=daemon cargo run -p ot-app  # open the app against that daemon
```

Without `OT_SOURCE` the app opens on demo data, which is a quick way to look around with no daemon
running.

On macOS, the packaged app is the better way to use it day to day: [install it](#install), or build it
yourself. It carries `otd`, `ot` and `ot-mcp` inside the bundle and runs the daemon as a login item:

```bash
cargo xtask package-dioxus            # OpenThrottle.app and a DMG, in target.noindex/package/dioxus-macos/
```

A locally packaged build is signed ad hoc, which is fine on the Mac that built it and not
distributable. Signing, notarization and TestFlight are covered in [docs/release.md](docs/release.md).

## The daemon

`otd` keeps its data in `~/.openthrottle/apex/` (`otd.db`, `otd.sock`, `logs/`). `--db` and `--socket`,
or `OTD_DB` and `OTD_SOCKET`, point it elsewhere; `otd --help` lists the rest.

```bash
cargo run -p otd                      # in the foreground
cargo run -p ot -- daemon start       # in the background; also `daemon stop` and `daemon status`
cargo run -p ot -- doctor             # daemon health, schema, model cache, logs, agent CLIs and logins
```

## Agents

OpenThrottle runs the agent CLIs installed on your machine, with the logins they already have. It
finds each one on `PATH`, or where its variable points:

| Agent | Variable |
| --- | --- |
| `claude` | `OT_CLAUDE_BIN` |
| `codex` | `OT_CODEX_BIN` |
| `antigravity` | `OT_AGY_BIN` |
| `cursor` | `OT_CURSOR_BIN` |
| `grok` | `OT_GROK_BIN` |
| `opencode` | `OT_OPENCODE_BIN` |
| `copilot` | `OT_COPILOT_BIN` |
| `pi` | `OT_PI_BIN` |
| `goose` | `OT_GOOSE_BIN` |
| `cline` | `OT_CLINE_BIN` |
| `hermes` | `OT_HERMES_BIN` |

`ot doctor` ends with an `agents:` section, one line per CLI: its version and the login a run would
bill, such as `codex  codex-cli 0.172.0  logged in (subscription)`. For a CLI that is missing or logged
out, it prints the command that fixes it. A probe that fails reads `login status unknown` and never
fails the check. `ot doctor --json` carries the same list as `agents`.

## The MCP server

`ot-mcp` gives an agent your plans and tasks. With the packaged app installed, register it with:

```bash
ot mcp install                        # Claude Code and Codex, whichever are installed
```

To register a build of your own (`cargo build --release -p ot-mcp`, which lands in
`target.noindex/release/ot-mcp`) or another client, see
[applications/mcp/README.md](applications/mcp/README.md).

## iPhone and iPad

The released iPhone companion is coming soon. Today you build the app from source.

The simulator build reads this Mac's daemon directly:

```bash
cargo xtask package-dioxus-mobile --simulator
xcrun simctl install booted target.noindex/package/dioxus-ios-sim/OpenThrottle.app
```

To see the pairing flow in the simulator, launch the app with `OT_SOURCE=remote`, which overrides the
source baked into the build. The app runs on iOS 26 and iOS 27; for iOS 27 the build uses two patched crates, which
[vendor/README.md](vendor/README.md) explains. On iOS 27 it has been checked only in a simulator (27.3, on
2026-12-28): pairing with a pasted code, reconnecting after a relaunch and after the background, the on-screen
keyboard, turning the phone, thread links, and opening and closing the QR scanner. A simulator has no camera, so
scanning a code was not checked, and neither was a real iPhone on iOS 27.

A device build needs a signing identity and a provisioning profile:

```bash
IOS_SIGNING_IDENTITY="Apple Development: Your Name (XXXXXXXXXX)" \
    IOS_PROVISIONING_PROFILE="$HOME/Downloads/OpenThrottle_Dev.mobileprovision" \
    cargo xtask package-dioxus-mobile

xcrun devicectl list devices
xcrun devicectl device install app --device <device-id> target.noindex/package/dioxus-ios/OpenThrottle.app
```

A phone pairs with the Mac at first launch. Turn phone access on, then scan or paste the code:

```bash
ot phone-access on
ot pair                               # a one-time code, as a QR code and as text
```

How the connection is secured is in [docs/remote-access.md](docs/remote-access.md).

## Bringing your history

Two imports run only when you run them, skip what they already imported, and print what they did:

```bash
ot import vibe-kanban <export.zip>    # a Vibe Kanban export, as projects, plans and tasks
ot import sessions                    # Claude Code, Codex and Pi sessions (read-only), as searchable, resumable chats
```

The rules are in [docs/openthrottle/first-time-onboarding.md](docs/openthrottle/first-time-onboarding.md).

## Building releases

```bash
cargo build --release -p otd -p ot -p ot-mcp   # the binaries, into target.noindex/release/
cargo xtask package-dioxus --version 0.1.0     # OpenThrottle.app (with the daemon) and a DMG
cargo xtask package-dioxus-mobile              # the iPhone and iPad app
```

Tagging a release, signing and notarization are in [docs/release.md](docs/release.md).

### OpenThrottle Beta (SwiftUI)

An earlier SwiftUI app lives in `native/apple`. It is frozen: kept, but no longer updated or released.
`cargo xtask apple-app` still builds it, as [native/README.md](native/README.md) describes.

## Contributing

```bash
cargo xtask install-hooks                    # once per clone: commit lint and the attribution guard
bash skills/ot-skill-sync/scripts/sync.sh    # once per clone: link the agent skills
cargo check --workspace                      # the fast check
cargo xtask ci --base origin/main            # the gate for a branch, scoped to what it changed
```

The gate needs `cargo-nextest` and `cargo-deny` (`cargo install --locked cargo-nextest cargo-deny`). CI on pull
requests is paused for now, so run the gate before you push and say in the pull request that it
passed.

[AGENTS.md](AGENTS.md) is the guide for contributors and for the agents working here: the layout, the
conventions, and how commits and pull requests are shaped. Bugs and ideas are welcome as
[issues](https://github.com/OpenThrottle/apex/issues).

## Licence

OpenThrottle is open source under the [Apache-2.0 licence](LICENSE.md).
