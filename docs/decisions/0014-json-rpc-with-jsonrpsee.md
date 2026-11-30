# ADR-14: JSON-RPC 2.0 with `jsonrpsee`

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The typed RPC of ADR-09 is JSON-RPC 2.0 using `jsonrpsee`, with the method traits defined in the `api` crate.

## Consequences

Subscriptions (live task status, streaming output) come from `jsonrpsee`. The wire format is inspectable JSON.
