# ADR-15: Pinned self-signed TLS, private networks only

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The daemon's TLS certificate is self-signed and pinned through its fingerprint in the pairing QR code. Away from home the phone connects only through Tailscale or another private network. No relay, no open router port.

## Consequences

No certificate authority and no public exposure. Remote access depends on the user running a private network.
