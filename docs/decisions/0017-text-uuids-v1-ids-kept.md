# ADR-17: IDs are TEXT UUIDs; v1 IDs are kept

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

IDs are UUIDs stored as TEXT. Rows imported from v1 keep their v1 UUIDs; new rows get UUIDv7.

## Consequences

Existing `Plan-Id:` / `Task-Id:` commit footers still resolve after import. New IDs sort by creation time.
