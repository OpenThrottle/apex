# ADR-04: An all-Rust agent runner

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The agent runner (drivers, the OT Loop) is all Rust. v1's TypeScript drivers and their replay fixtures are the specification and the tests, not code to wrap.

## Consequences

Driver behaviour is re-derived from v1's fixtures in `fixtures/replays/`. No transitional TS driver process.
