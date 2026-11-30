# ADR-08: The UI framework is decided by a spike

- **Status:** Superseded by [ADR-22](0022-swiftui-and-dioxus-both-kept.md)
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

Dioxus is the working pick but is NOT committed. The UI spike builds the live plan-run screen in both Dioxus and SwiftUI on one `app-core` screen model, and the spike review decides. GPUI is dropped because it has no iOS. Whatever wins, four rules keep the door open: `app-core` has no UI-framework dependency (enforced by `cargo xtask check-boundaries`); screens are typed event → state + effects models tested headless; the UniFFI Swift build runs in CI from day one; design tokens are data.

## Consequences

`app-core` stays portable, so switching frameworks later costs views, not logic. The UniFFI pipeline (`crates/ffi`, `native/generated/`) exists before any screen does.
