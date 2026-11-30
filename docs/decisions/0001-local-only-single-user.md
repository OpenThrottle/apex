# ADR-01: Local-only, single user, no sync engine

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

apex runs on one person's machine for one user. There is no sync engine and no server-side multi-tenancy. The schema is designed as one SQLite file per user, so hosting later means one file per tenant rather than a redesign.

## Consequences

No accounts, sync conflicts or tenancy columns. Hosting, if it ever comes, starts from one file per tenant. A second user means a second data file, not shared tables.
