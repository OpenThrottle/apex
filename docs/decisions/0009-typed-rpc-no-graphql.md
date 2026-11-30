# ADR-09: No GraphQL: a typed RPC defined in the `api` crate

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

There is no GraphQL surface. The API is a typed RPC defined in the `api` crate, served over a Unix socket locally and TCP+TLS for the phone, encoded as JSON for now.

## Consequences

Rust clients share the `api` crate's types; Swift gets them through UniFFI. No schema codegen step between UI and server.
