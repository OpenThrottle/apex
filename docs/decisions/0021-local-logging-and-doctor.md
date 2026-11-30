# ADR-21: Local logging and `ot doctor`

- **Status:** Accepted
- **Date:** 2026-11-29
- **Source:** OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1 (grilled with the user)

## Decision

`tracing` writes rotating logs to `~/.openthrottle/apex/logs/`. The OpenTelemetry exporter is off by default and no telemetry is sent. `ot doctor` reports daemon health, the schema version, the model cache and paired devices.

## Consequences

Diagnosis is local and opt-in. `ot doctor` is the first thing to ask a user to run.
