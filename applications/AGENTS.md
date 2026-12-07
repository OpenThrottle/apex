# applications/AGENTS.md

Binaries only. Each one is a thin shell over the crates: argument parsing, wiring and process
lifecycle, nothing a test would want to call directly. Logic that a second binary could use belongs in
a crate.

| Folder | Binary | Role |
| --- | --- | --- |
| `daemon/` | `otd` | Owns the SQLite file, the job runner and agent runs; serves the `api` over a Unix socket and TCP+TLS (ADR-09, ADR-12) |
| `cli/` | `ot` | The command line; agent hooks run as `ot hook <event>` (ADR-05); `ot doctor` reports health, with one line per forge (CLI, sign-in, repositories using it; ADR-21) |
| `mcp/` | `ot-mcp` | The MCP server over stdio, talking to `otd` through `ot-client` (ADR-03) |
| `app/` | `ot-app` | The Dioxus app shell over `ot-ui`, for Linux, Windows and as the cross-platform fallback; the Apple app is SwiftUI in `native/apple` (ADR-22). `OT_SOURCE=remote` connects it to a paired daemon (see [docs/remote-access.md](../docs/remote-access.md)) |

Only `otd` may depend on `ot-service` and the backend crates; every other binary reaches the daemon
through `ot-client`. The one exception is `ot import v1`, which uses `ot-import` (and so `ot-store` and
`ot-search`) to write the SQLite file directly until cutover (ADR-18). `cargo xtask check-boundaries` enforces it.

## Building `ot-app` (Dioxus)

`cargo check -p ot-app` needs nothing extra on macOS and Windows. On Linux install the Dioxus desktop
system packages first (the Linux CI job does the same):

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev libxdo-dev libayatana-appindicator3-dev
```

`cargo run -p ot-app` gives a styled app: `ot-ui` inlines its two stylesheets unless `dx` launched it,
since `asset!` links resolve only under `dx`. Under `dx serve` they stay asset links, so CSS edits
hot-reload.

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
`target/package/dioxus-<os>/` (an `.app` and DMG on macOS). It checks `dx` against `Cargo.lock` first
and sets the `libLLVM.dylib` workaround itself. Pass `--target <triple>` for another architecture, such
as `x86_64-apple-darwin` (add it with `rustup target add` first). The bundle is the app window only:
unlike `package-macos` it carries no `otd`, `ot` or `ot-mcp`, no login item and no signing, so it needs
a daemon that is already running.

## Packaging and the login item (macOS)

The macOS release bundles `otd`, `ot` and `ot-mcp` next to the SwiftUI app, and the app registers `otd`
as an `SMAppService` launch agent (ADR-12). `cargo xtask package-macos` assembles, signs and wraps it in a
DMG; the agent's plist is written there (`xtask/src/package.rs`), so changing `otd`'s name, location or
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
(`native/apple/Shared/DaemonStartLogic.swift`) counts on launchd retrying a failed spawn that soon. `ot` and `otd` canonicalize `current_exe()`
before looking for each other, because `ot` may run through a symlink from `ot cli install`. The
`ot-mcp` registration always uses the bundle path, never that symlink (`ot mcp`, `ot cli`). Uninstalling
is `ot uninstall` (`applications/cli/src/uninstall.rs`); the app's Settings unregisters the login item
first and passes `--app`, because the command refuses (exit 78) while the launch agent is loaded. Its
label is kept equal to the plist's by a test. See [docs/release.md](../docs/release.md).
