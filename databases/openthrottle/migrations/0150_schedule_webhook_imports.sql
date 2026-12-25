-- The webhook settings a v1 import carries for a schedule that has no relay endpoint yet. v1's
-- token and secret are never imported; enabling the schedule issues a new URL and secret and
-- consumes this row (plan 01a2a1b8, ADR-18).
CREATE TABLE schedule_webhook_imports (
    schedule_id TEXT PRIMARY KEY NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    -- WebhookConfig as JSON.
    config      TEXT NOT NULL CHECK (json_valid(config))
) STRICT;
