# Vendored crates

Two third-party crates, patched so the iPhone app launches on iOS 27 (OT plan
`01a2ba9a-0376-7552-8b50-d9b98a8cce39`). UIKit stops an app built with the iOS 27 SDK that has not adopted the `UIScene` life cycle, and no Dioxus 0.7 release has it
(0.7.12, read 2026-12-28). `[patch.crates-io]` in the root `Cargo.toml` uses them. They are outside the
workspace, so its lints and `cargo fmt` leave them alone. Do not edit them for anything else.

| Folder | Upstream | Changed |
| --- | --- | --- |
| `dioxus-desktop/` | crates.io 0.7.10 (DioxusLabs/dioxus `57d6794ad60b`) | `Cargo.toml`: tao 0.37 on iOS, 0.34 elsewhere, as in [dioxus#5893](https://github.com/DioxusLabs/dioxus/pull/5893) (`e1a1c6814703`). Left out: the headless tests, `Cargo.lock`, `default_icon.png` and the architecture picture. Added: the two licence files |
| `tao/` | crates.io 0.37.3 (sha256 `02ca9c0ce2a2`) | `src/platform_impl/ios/{app_state,scene}.rs`: [tao#1376](https://github.com/tauri-apps/tao/pull/1376) (`03cdd986ff9a`). Left out: the examples and `Cargo.lock` |

Only iOS compiles this tao. macOS, Linux and Windows keep the registry's tao 0.34 and wry 0.53.

**Why tao is here too.** Under scenes, the link that launches the app comes with the scene, and tao 0.37 drops
it: a thread link tapped while the app is closed would open the app and not the thread. tao 0.38 has the fix but
needs GTK 0.19, and Cargo allows one `gdk-sys` in a lockfile, so it cannot sit beside the desktop's tao 0.34.

## Dropping them

When a Dioxus release apex can move to has #5893 or a later tao on iOS:

1. Move `dioxus` in the root `Cargo.toml` to it, with the matching `dx` ([applications/AGENTS.md](../applications/AGENTS.md)).
   Moving to another 0.7 release without the fix means vendoring that `dioxus-desktop` instead: Cargo ignores
   a patch whose version does not match, with only a warning, and the crash comes back.
2. Delete `dioxus-desktop/` and its `[patch.crates-io]` line.
3. Delete `tao/` and its line once iOS resolves tao 0.38 or later
   (`cargo tree -p ot-app --target aarch64-apple-ios --no-default-features --features mobile -i tao`). Until then
   keep it, on the same 0.37 version.
4. With both gone, delete this folder, `"vendor"` in the workspace's `exclude`, the `vendor/` lines in
   `.gitattributes` and `xtask/src/affected.rs`.
5. `add_scene_manifest` in `xtask/src/package_dioxus.rs` can go when `dx` writes `UIApplicationSceneManifest`.
6. Package for the simulator and launch it on iOS 27 and iOS 26. Then open a thread link with the app closed:
   `xcrun simctl openurl booted openthrottle://chat/<id>`.
