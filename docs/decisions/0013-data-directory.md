# ADR-13: Data lives in `~/.openthrottle/apex/`

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

apex keeps its data in `~/.openthrottle/apex/`. It shares only v1's checksum-pinned `~/.openthrottle/models` cache.

## Consequences

v1 and apex can run side by side without touching each other's data. The embedding model is downloaded once.
