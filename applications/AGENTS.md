# applications/AGENTS.md

Binaries only. Each one is a thin shell over the crates: argument parsing, wiring and process
lifecycle, nothing a test would want to call directly. Logic that a second binary could use belongs in
a crate.

| Folder | Binary | Role |
| --- | --- | --- |
| `daemon/` | `otd` | Owns the SQLite file, the job runner and agent runs; serves the `api` over a Unix socket (a named pipe on Windows) and TCP+TLS (ADR-09, ADR-12) |
| `cli/` | `ot` | The command line; agent hooks run as `ot hook <event>` (ADR-05); `ot doctor` reports health, with one line per forge (CLI, sign-in, repositories using it; ADR-21) |
| `mcp/` | `ot-mcp` | The MCP server over stdio, talking to `otd` through `ot-client` (ADR-03). Its tools are a core plus ten optional toolsets picked with `--toolsets` (all on by default; otd gives loop runs and delegated chats `none`, the core only): see its [README](mcp/README.md#toolsets) |
| `app/` | `ot-app` | The Dioxus app shell over `ot-ui`: the only UI being built, for macOS, iOS, Linux and Windows. The SwiftUI app in `native/apple` is frozen (plan `9be2c046`, overriding ADR-22). `dx build --ios --no-default-features --features mobile` builds it for the iOS simulator. `OT_SOURCE=remote` connects it to a paired daemon (see [docs/remote-access.md](../docs/remote-access.md)) |

Only `otd` may depend on `ot-service` and the backend crates; every other binary reaches the daemon
through `ot-client`. The one exception is `ot import v1`, which uses `ot-import` (and so `ot-store` and
`ot-search`) to write the SQLite file directly until cutover (ADR-18). `cargo xtask check-boundaries` enforces it.

## Building `ot-app` (Dioxus)

To check a UI change in the running app, use `cargo xtask verify-app <scenario> --out <dir>` (in a loop
run, leave out `--out`: it writes into `OT_SCREENSHOT_DIR`): it builds `otd` and `ot-app` from the
worktree, drives a seeded sandbox with no real agent and writes window-only PNGs. The scenarios and
how to add one: [docs/verify-app.md](../docs/verify-app.md).

Building `ot-app` needs nothing extra on macOS and Windows. On Linux install the Dioxus desktop
system packages first (the Linux CI job does the same):

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev libxdo-dev libayatana-appindicator3-dev
```

`cargo run -p ot-app` gives a styled app: `ot-ui` inlines its two stylesheets unless `dx` launched it,
since `asset!` links resolve only under `dx`. Under `dx serve` they stay asset links, so CSS edits
hot-reload.

`cargo xtask dev-app` (macOS) wraps the dev build in `target.noindex/dev-app/OpenThrottle Dev.app`, bundle id
`ai.openthrottle.apex.dev`, for tools that find an app by its id, such as computer use. It has no
login item, so it leaves the installed daemon alone; pass the app's environment with `open --env`.

To try it against a real agent without touching your data, give it a second `otd` of its own. The flags
are enough: keep the real `HOME`, where the agent CLIs are signed in.

```bash
S=/tmp/ot-live; mkdir -p -m 700 $S/data   # short: a socket path holds about 100 bytes
env -u OTD_SOCKET target.noindex/debug/otd --db $S/data/otd.db --socket $S/data/otd.sock \
  --sign-in off --secrets memory --textgen off --forge fake
open -n "target.noindex/dev-app/OpenThrottle Dev.app" --env OT_SOURCE=daemon \
  --env OTD_SOCKET=$S/data/otd.sock --env OT_APP_CACHE_DIR=$S/cache
```

Bundles and `dx serve` use `dx` (dioxus-cli), which must match the `dioxus` version in `Cargo.lock`
(currently 0.7.10; a mismatched `dx` rewrites assets and the wasm/desktop glue differently). Install
exactly that version, and bump it whenever the `dioxus` dependency moves:

```bash
cargo install dioxus-cli --version 0.7.10 --locked
dx --version   # must print 0.7.10
```

`dx build --release` strips the binary with `rust-objcopy`, which ships in the `llvm-tools` rustup
component; `rust-toolchain.toml` lists it, so a fresh `rustup` install has it. If `rust-objcopy` still
reports a missing `libLLVM.dylib` on macOS, run
`DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib" dx build --release`.

`cargo xtask package-dioxus` bundles the app for the host platform with `dx bundle --release` into
`target.noindex/package/dioxus-<os>/`. It checks `dx` against `Cargo.lock` first and sets the `libLLVM.dylib`
workaround itself. On macOS `dx` makes only the `.app` (`--package-types macos`), and the command makes it the release: `OpenThrottle.app` with `otd`, `ot`,
`ot-mcp` and the login-item plist, given the Icon Composer icon `applications/app/assets/AppIcon.icon`
in place of the square `.icns` `dx` makes (macOS 26 and later put a square icon on a grey plate; `actool` compiles it on a macOS 26+ host, and on an older one, the `macos-15` release fallback, the committed `AppIcon.compiled/` from `cargo xtask app-icon` is copied after a staleness check), signed (with `APPLE_SIGNING_IDENTITY`, else an Apple Development identity from the keychain, else
the `cargo xtask local-signing` identity, else ad hoc; the last three keep no hardened runtime, and
only a team id lets an update start `otd` on its first try, see docs/release.md) and wrapped in
`OpenThrottle-<version>-macos-<arch>.dmg` (`arm64` or `x86_64`, the host's; a release builds one on each of a `macos-26` and a `macos-26-intel` runner). Elsewhere it leaves `dx`'s installers as they are; `--target
<triple>` builds another architecture there (a macOS `--target` is refused, since the daemon is built for
this one).

`cargo xtask package-dioxus-mobile` builds the iPhone and iPad app into `target.noindex/package/dioxus-ios/`:
named, given the app icon and a launch screen, then signed into an IPA when `IOS_SIGNING_IDENTITY` and
`IOS_PROVISIONING_PROFILE` are set (the profile must be for `ai.openthrottle.apex.dioxus`), ad hoc
otherwise; `--upload` sends the IPA to TestFlight. `--simulator` builds for the iOS simulator into
`target.noindex/package/dioxus-ios-sim/` (`rustup target add aarch64-apple-ios aarch64-apple-ios-sim` once).

Packaged builds show real data, not the demo: the xtask bakes the source in at build time
(`OT_APP_SOURCE`, `OT_APP_SOCKET`, read with `option_env!` in `src/main.rs`) because an app opened from
the Dock or the home screen has no environment. macOS uses the local daemon; iOS devices, Linux and
Windows use a paired one, and show the pairing screen (`ot_ui::PairingScreen`) until a code is pasted;
the simulator reads this Mac's socket. An `OT_SOURCE` in the environment still wins.

## The login entry (Windows)

On Windows the app adds an entry to the user's `Run` key that starts `otdw` (`applications/daemon/src/otdw`),
which runs `otd` without a window and again after a crash; `src/daemon_agent/windows.rs`, with the same states
as macOS's (`src/daemon_agent/mac.rs`). `otd` must exit 0 on a deliberate stop there too. See
[docs/windows.md](../docs/windows.md).

## Packaging and the login item (macOS)

The macOS release bundles `otd`, `ot` and `ot-mcp` next to the Dioxus app, and the app registers `otd`
as an `SMAppService` launch agent at launch (ADR-12; `src/daemon_agent.rs`, a port of the frozen SwiftUI
app's `DaemonService.swift`) and runs `ot mcp repair`. `cargo xtask package-dioxus` assembles, signs and
wraps it in a DMG. `cargo xtask package-macos` now builds only the frozen SwiftUI app, as
`OpenThrottle Beta.app` with no daemon, so the two never register the same agent. The agent's plist is
written by `xtask/src/package.rs`, so changing `otd`'s name, location or
its crash/exit behaviour means changing that plist too. `otd` must exit 0 on a deliberate stop and
non-zero on a crash: the plist's `KeepAlive` restarts only on the latter. The plist sets no `--tcp`: phone
access is the saved setting `otd` reads from `phone-access.json` in its data folder, so enabling it never
needs a plist change. The plist does pass `--resolve-path`, the only caller that does: `otd` then sets its
own PATH (`crates/service/src/path_env.rs`) before the runtime starts. It never waits for the login shell
to do so once that shell has answered before: it starts from the PATH saved last time, listens, and asks
the shell in the background; agent lookups and agent children wait for that answer
(`ot_agents::search_path::settled`) and get the new PATH live. Only the very first start asks the shell
before listening. `otd`'s own tools (`git`, the forge CLIs) are found on the PATH it started with, so a
PATH change reaches them one daemon restart later than it reaches the agents. The plist's
`ThrottleInterval` is 1 s on purpose: the app's start sequence
(`daemon_agent::plan`) counts on launchd retrying a failed spawn that soon. `ot` and `otd` canonicalize `current_exe()`
before looking for each other, because `ot` may run through a symlink from `ot cli install`. The
`ot-mcp` registration always uses the bundle path, never that symlink (`ot mcp`, `ot cli`). Uninstalling
is `ot uninstall` (`applications/cli/src/uninstall.rs`); the app's Settings unregisters the login item
first and passes `--app`, because the command refuses (exit 78) while the launch agent is loaded. Its
label is kept equal to the plist's by a test. See [docs/release.md](../docs/release.md).
