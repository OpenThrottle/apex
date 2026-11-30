# ADR-18: A re-runnable importer, retired at cutover

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The v1 importer can be re-run safely, updating rows by v1 ID. At cutover v1 goes read-only, the importer runs one last time, and it is retired.

## Consequences

Import can be rehearsed as often as needed before cutover. Its write rules must be explicit (v1 wins for imported rows; rows created in v2 are never touched).
