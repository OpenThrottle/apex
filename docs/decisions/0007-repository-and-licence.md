# ADR-07: The repository: `OpenThrottle/apex`, private, Apache-2.0 plus EULA

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The rebuild lives in `OpenThrottle/apex`, a private repository (empty as of 2026-11-30), licensed Apache-2.0 plus the EULA, like v1.

## Consequences

Private means macOS CI minutes cost about 10× Linux ones, which shapes ADR-11. `LICENSE.md` and `LICENSE-EULA.md` are copied from v1.
