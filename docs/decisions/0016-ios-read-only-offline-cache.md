# ADR-16: iOS keeps a read-only cache while offline

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The iOS app keeps a read-only cache, marked stale, while the daemon is unreachable. Writes are disabled offline.

## Consequences

No offline write queue and no conflict resolution, consistent with ADR-01.
