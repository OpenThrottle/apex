# ADR-19: Distribution: notarized DMG and TestFlight

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

macOS ships as a notarized Developer ID DMG, with in-app updates after the first release. iOS ships through TestFlight. No App Store yet.

## Consequences

Needs an Apple Developer Program membership and signing secrets in CI. Release builds run on macOS runners, on tags only.
