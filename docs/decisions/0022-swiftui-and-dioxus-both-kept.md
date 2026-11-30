# ADR-22: Keep both UI frameworks: SwiftUI on Apple, Dioxus everywhere

- **Status:** Accepted
- **Date:** 2026-11-30
- **Supersedes:** [ADR-08](0008-ui-framework-decided-by-spike.md)
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task "Decide the UI framework: Dioxus
  or SwiftUI" (decided with the user)

## Context

ADR-08 had a spike pick one framework. The UI spike and the app-screens task then built the live
run screen and all five core screens in both, on one `app-core`:

| | Dioxus | SwiftUI |
| --- | --- | --- |
| Launch to first content | 482 ms | 283 ms |
| Memory while streaming 2,000 lines/s | 217 MB (app + WebKit, 4 processes) | 96 MB (1 process) |
| Third-party crates | 422 | 183 |
| Code for the five screens, shell included | about 650 Rust + 160 CSS | about 1,090 Swift |
| Hot reload | works (`dx`), with remount glitches | not measured |
| Platforms | macOS, iOS, Linux, Windows | macOS, iOS |

SwiftUI is faster, lighter and uses real system controls. Dioxus is the only route to Linux and
Windows desktop, which the user wants eventually.

## Decision

Keep both, deliberately, and accept the cost of two view layers for now:

- **SwiftUI is the Apple app.** The macOS and iOS releases (ADR-19) ship the SwiftUI app in
  `native/apple`, because on the platforms ADR-02 polishes first it is clearly faster and lighter.
- **Dioxus is the cross-platform app** (`ot-ui`, `ot-app`): the Linux and Windows desktop app, and
  the fallback for every platform if native Swift is ever dropped.
- Every core screen keeps an implementation in both. A screen is a typed `app-core` model first;
  the two view layers render it and decide nothing.
- ADR-08's four keep-the-door-open rules stay in force: no UI framework in `app-core` (enforced by
  `cargo xtask check-boundaries`), headless-tested screen models, the UniFFI Swift build in the
  local gate and CI, and design tokens as data.

## Consequences

- Each UI change is made twice. Agent ease was the same in both on the spike's test change, so the
  cost is time, not risk. Keep view code thin so the duplication stays small.
- ADR-02's condition is met: Linux and Windows desktop compile in CI through Dioxus. They are not
  polished in the first release.
- SwiftUI changes keep costing macOS CI minutes (ADR-11); its path filter already covers
  `native/` and `crates/ui`.
- Dioxus stays in the dependency tree with its NCSA licence exception in `deny.toml`.
- Open Dioxus tooling friction from the app-screens task remains to fix: pin `dx` to the `dioxus`
  version, and work around `dx build --release` failing to strip (`rust-objcopy` cannot find
  `libLLVM.dylib`).
- Revisit if keeping both slows the work down: dropping SwiftUI leaves a working cross-platform app,
  and dropping Dioxus costs only views, not logic.
