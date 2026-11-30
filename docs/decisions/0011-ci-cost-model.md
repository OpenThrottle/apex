# ADR-11: CI: Linux on every PR, Apple targets on demand

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

CI runs on Linux for every PR: fmt, clippy, nextest, cargo-deny and check-boundaries, scoped by `cargo xtask affected`. Apple-target checks (the UniFFI Swift build, iOS, SwiftUI) run only when a PR touches `app-core`, `client`, `ffi`, `ui` or `native/`, plus nightly on `main`. Pushes are batched once per plan. No self-hosted runner.

## Consequences

A plain backend PR never pays for macOS minutes. An Apple-side break outside those paths is caught nightly, not on the PR that caused it.
