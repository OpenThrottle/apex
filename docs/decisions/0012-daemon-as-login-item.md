# ADR-12: `otd` runs as a login item

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

`otd` runs as an `SMAppService` login item with a menu-bar status item, so it outlives the app window. `ot` can also start it headless and in CI.

## Consequences

Agent runs keep going with the app closed. Every UI is a thin client of the daemon.
