# ADR-10: The phone pairs by QR code

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

The phone pairs by scanning a QR code carrying a one-time secret, which it exchanges for a per-device token kept in the iOS Keychain. The daemon lists paired devices and can revoke them. No accounts, no passwords.

## Consequences

Device trust is per device and revocable. There is no password store to protect.
