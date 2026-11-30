# ADR-03: Write the MCP server in Rust from day one

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The MCP server `ot-mcp` is written in Rust with `rmcp`, talking to `otd` through the `client` crate. No TypeScript MCP server carries over.

## Consequences

No Node on the user's machine for MCP. Tool parity with v1's openthrottle-mcp is a tracked task, not an assumption.
