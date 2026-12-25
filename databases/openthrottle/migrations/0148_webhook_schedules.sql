-- Webhook schedules (plan 01a2a1b8, W7 to W10): a schedule kind started by a delivery to a relay
-- URL rather than a clock, the endpoint it listens on, and a record of every delivery.
--
-- SQLite cannot widen a CHECK, so `schedule_runs` is rebuilt with trigger 'webhook' allowed. Every
-- column added since 0034 is carried over.

DROP INDEX schedule_runs_by_schedule;
DROP INDEX schedule_runs_open;
DROP INDEX schedule_runs_by_turn;
DROP INDEX schedule_runs_by_resume_of;
ALTER TABLE schedule_runs RENAME TO schedule_runs_old;

CREATE TABLE schedule_runs (
    id                    TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    schedule_id           TEXT    NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    trigger               TEXT    NOT NULL CHECK (trigger IN (
                              'schedule', 'catchUp', 'runNow', 'resume', 'webhook')),
    status                TEXT    NOT NULL CHECK (status IN (
                              'QUEUED', 'RUNNING', 'COMPLETED', 'FAILED', 'CANCELLED',
                              'INTERRUPTED', 'USAGE_LIMITED', 'SKIPPED')),
    chat_id               TEXT    REFERENCES chats (id) ON DELETE SET NULL,
    turn_id               TEXT    REFERENCES chat_turns (id) ON DELETE SET NULL,
    checkout_id           TEXT,
    checkout_path         TEXT,
    scheduled_for         INTEGER NOT NULL,
    outcome               TEXT,
    usage_limit_window    TEXT,
    usage_limit_resets_at INTEGER,
    created_at            INTEGER NOT NULL,
    started_at            INTEGER,
    finished_at           INTEGER,
    resume_of_run_id      TEXT    REFERENCES schedule_runs (id) ON DELETE SET NULL,
    held_reason           TEXT,
    permission_denials    INTEGER NOT NULL DEFAULT 0,
    quiet                 INTEGER NOT NULL DEFAULT 0,
    queued_reason         TEXT,
    compact_checked       INTEGER NOT NULL DEFAULT 0
) STRICT;

INSERT INTO schedule_runs (id, schedule_id, trigger, status, chat_id, turn_id, checkout_id,
                           checkout_path, scheduled_for, outcome, usage_limit_window,
                           usage_limit_resets_at, created_at, started_at, finished_at,
                           resume_of_run_id, held_reason, permission_denials, quiet,
                           queued_reason, compact_checked)
SELECT id, schedule_id, trigger, status, chat_id, turn_id, checkout_id, checkout_path,
       scheduled_for, outcome, usage_limit_window, usage_limit_resets_at, created_at, started_at,
       finished_at, resume_of_run_id, held_reason, permission_denials, quiet, queued_reason,
       compact_checked
FROM schedule_runs_old;

DROP TABLE schedule_runs_old;

CREATE INDEX schedule_runs_by_schedule ON schedule_runs (schedule_id, created_at DESC, id DESC);
CREATE INDEX schedule_runs_open ON schedule_runs (schedule_id) WHERE status IN ('QUEUED', 'RUNNING');
CREATE INDEX schedule_runs_by_turn ON schedule_runs (turn_id) WHERE turn_id IS NOT NULL;
CREATE INDEX schedule_runs_by_resume_of ON schedule_runs (resume_of_run_id)
    WHERE resume_of_run_id IS NOT NULL;

-- A webhook schedule's endpoint: one per schedule. The URL's token is never stored, only its
-- sha256; the HMAC secret lives in the Keychain and `secret_ref` names it, never SQLite.
CREATE TABLE schedule_webhooks (
    schedule_id       TEXT    PRIMARY KEY NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    relay_endpoint_id TEXT    NOT NULL,
    token_hash        TEXT    NOT NULL UNIQUE CHECK (length(token_hash) = 64),
    secret_ref        TEXT    NOT NULL,
    -- WebhookConfig as JSON: preset, tolerance, filters, dedupe key, coalescing, rate caps.
    config            TEXT    NOT NULL CHECK (json_valid(config)),
    rotated_at        INTEGER NOT NULL
) STRICT;

-- Every delivery otd pulled from the relay, whatever became of it (W9: exactly one outcome).
CREATE TABLE webhook_deliveries (
    id                TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    schedule_id       TEXT    NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    -- The relay's id for it: recording the same delivery twice (a pull repeated after a crash)
    -- is refused here.
    relay_delivery_id TEXT    NOT NULL UNIQUE,
    received_at       INTEGER NOT NULL,
    outcome           TEXT    NOT NULL CHECK (outcome IN (
                          'accepted', 'badSignature', 'staleTimestamp', 'filtered', 'duplicate',
                          'coalesced', 'rateLimited', 'overlapping', 'tooLarge', 'invalidJson',
                          'expired')),
    reason            TEXT,
    -- [[name, value], ...] with secrets already redacted.
    headers           TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(headers)),
    -- NULL for a delivery over the cap, and once pruned (7 days).
    body              BLOB,
    rendered_prompt   TEXT,
    -- The dedupe key's value, remembered for 7 days (accepted deliveries only count).
    dedupe_key        TEXT,
    run_id            TEXT    REFERENCES schedule_runs (id) ON DELETE SET NULL,
    created_at        INTEGER NOT NULL
) STRICT;

CREATE INDEX webhook_deliveries_by_schedule ON webhook_deliveries (schedule_id, received_at DESC, id DESC);
CREATE INDEX webhook_deliveries_dedupe ON webhook_deliveries (schedule_id, dedupe_key)
    WHERE dedupe_key IS NOT NULL AND outcome = 'accepted';
CREATE INDEX webhook_deliveries_by_age ON webhook_deliveries (received_at);

-- Relay tokens to revoke: a deleted schedule's, or one rotated away. Deleting the row that held
-- the token must not strand it at the relay (v1's gap), so the hash waits here until the relay
-- has confirmed the revoke.
CREATE TABLE webhook_revocations (
    token_hash        TEXT    PRIMARY KEY NOT NULL CHECK (length(token_hash) = 64),
    relay_endpoint_id TEXT    NOT NULL,
    created_at        INTEGER NOT NULL
) STRICT;
