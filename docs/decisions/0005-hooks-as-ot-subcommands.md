# ADR-05: Hooks are subcommands of `ot`

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

Agent hooks run as `ot hook <event>`, subcommands of the single `ot` binary. No hook needs Node or a script interpreter.

## Consequences

One binary to install and version. Hook logic is typed Rust and tested like any other code.
