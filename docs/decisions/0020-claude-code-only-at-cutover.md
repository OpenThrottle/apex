# ADR-20: Only Claude Code is required at cutover

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

Only the Claude Code driver is required at cutover. Codex and Gemini come afterwards on the same driver interface.

## Consequences

The driver trait must not bake in Claude, but only one driver has to ship.
