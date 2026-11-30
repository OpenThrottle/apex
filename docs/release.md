# Releasing apex on macOS and iOS

ADR-19 sets the shape: macOS ships as a notarized Developer ID DMG, iOS through TestFlight, no App
Store. ADR-22: both ship the SwiftUI app in `native/apple`; Dioxus is for Linux and Windows. In-app
updates are not built yet.

**An Apple Developer Program membership (paid, per year) is required** for everything marked "needs
membership" below: the Developer ID certificate, notarization, the iOS distribution certificate, the
provisioning profile and the App Store Connect API key. Without it the packaging commands still run,
ad-hoc signed, which is fine for local testing but not distributable (Gatekeeper rejects it on other
Macs).

## What a release contains

`OpenThrottle.app`, assembled by `cargo xtask package-macos`:

| Path in the bundle | What |
| --- | --- |
| `Contents/MacOS/OpenThrottle` | The SwiftUI app. Its Info.plist sets `OT_SOURCE=daemon`, so it talks to `otd` |
| `Contents/MacOS/otd`, `ot`, `ot-mcp` | The release binaries (`otd` finds `ot` beside itself) |
| `Contents/Library/LaunchAgents/ai.openthrottle.otd.plist` | The launchd agent for `otd`: `BundleProgram` into the bundle, `RunAtLoad`, `KeepAlive` on crash only (a clean exit such as `ot daemon stop` stays stopped) |

On first launch the app registers that agent with `SMAppService` (`native/apple/Shared/DaemonService.swift`),
so `otd` starts at login and survives the app closing (ADR-12). The plist passes no `--tcp`: whether the login-item daemon serves phones is the saved **Phone access** setting (Settings in the app, or `ot phone-access on`), which `otd` reads from its data folder at start (see [docs/remote-access.md](remote-access.md)). macOS may ask the user to approve it
under System Settings, Login Items; the menu-bar item shows "Approve OpenThrottle in Login Items" and
opens that pane. The menu-bar item also offers Open, Restart Daemon (unregister then register) and Quit
(which leaves the daemon running). A build outside a bundle (`cargo xtask apple-app`) registers nothing.

The DMG is arm64 only, built on the runner's architecture.

## Cutting a release

```bash
git tag v0.1.0 && git push origin v0.1.0
```

`.github/workflows/release.yml` runs on `v*` tags only. It imports the certificate into a temporary
keychain, runs `cargo xtask package-macos` (build, sign with the hardened runtime, DMG, notarize,
staple), uploads the DMG to the GitHub release (created as a draft if missing), and, when the iOS
profile secret exists, runs `cargo xtask package-ios`, which uploads to TestFlight. The tag becomes the
bundle version (`v1.2.3-rc.1` becomes `1.2.3`); the run number becomes the build number.

## Secrets (repository settings, Actions)

| Secret | Needs membership | What |
| --- | --- | --- |
| `APPLE_SIGNING_IDENTITY` | yes | Full name of the Developer ID Application certificate, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_CERTIFICATE_P12_BASE64` | yes | `base64 -i cert.p12` of the Developer ID Application certificate and private key (add the Apple Distribution one too for iOS) |
| `APPLE_CERTIFICATE_PASSWORD` | yes | The password the `.p12` was exported with |
| `APPLE_API_KEY_ID` | yes | App Store Connect API key id (Users and Access, Integrations, Team Keys) |
| `APPLE_API_ISSUER` | yes | The issuer UUID on that same page |
| `APPLE_API_KEY_P8` | yes | The full text of `AuthKey_<id>.p8` (downloadable once). Used for notarization and the TestFlight upload |
| `IOS_PROVISIONING_PROFILE_BASE64` | yes | `base64 -i profile.mobileprovision`, an App Store distribution profile for `ai.openthrottle.apex.swiftui`. The iOS step is skipped while this is unset |
| `IOS_SIGNING_IDENTITY` | yes | e.g. `Apple Distribution: Name (TEAMID)` |

The API key needs the App Manager role or higher for TestFlight uploads. Register the bundle id
`ai.openthrottle.apex.swiftui` and create the app record in App Store Connect once, by hand.

## Running the steps locally

```bash
cargo xtask package-macos --version 0.1.0   # ad hoc unless APPLE_SIGNING_IDENTITY is set
cargo xtask package-ios                      # builds the device app; signs and uploads only with credentials
```

Outputs land in `target/package/macos/` (`OpenThrottle.app`, `OpenThrottle-<version>-macos-arm64.dmg`)
and `target/package/ios/`. The commands read the same variables as the workflow: `APPLE_SIGNING_IDENTITY`;
`APPLE_API_KEY_ID`, `APPLE_API_ISSUER` plus `APPLE_API_KEY_P8` (or `APPLE_API_KEY_PATH`, a `.p8` file);
`IOS_SIGNING_IDENTITY` and `IOS_PROVISIONING_PROFILE` (a path). Notarization needs a real identity.
A Developer ID build uses `native/apple/OpenThrottle.entitlements`: hardened runtime, no exceptions.

The Rust targets must be installed: `rustup target add aarch64-apple-ios`.

## Known gaps

- **The app icon is a placeholder, and the TestFlight upload is unverified.** The build compiles
  `native/apple/Assets.xcassets` with `xcrun actool` into `Assets.car` and merges the icon keys
  (`CFBundleIconName`, `CFBundleIcons`) into the Info.plist, so no Xcode project is needed for that. Not
  yet checked: a real App Store Connect validation of the plain-`swiftc` bundle. If it rejects something
  `actool` cannot fix, generate an Xcode project (XcodeGen or Tuist) for the iOS archive only.
- iOS `altool --upload-app` is the upload path; Apple has deprecated it in favour of `iTMSTransporter`,
  but it still accepts API keys.
- The release workflow has never run: it needs the secrets above and a pushed tag.
- No in-app updates (ADR-19: after the first release).
