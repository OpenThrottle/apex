# ADR-02: Polish macOS and iOS in the first release

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The first release polishes macOS and iOS. Linux and Windows desktop compile in CI but are not polished. Android comes later.

## Consequences

Design and QA effort goes to the Apple platforms. CI must keep Linux and Windows desktop compiling (if the UI framework allows it) so they do not rot.
