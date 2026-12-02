-- Schedules an agent makes through ot-mcp (plan 9be2c046): who created a schedule, and whether a
-- person has accepted it. An agent-made schedule starts disabled and 'pending' and cannot run
-- until the user approves it in an app; the MCP connection has no way to approve (the daemon
-- refuses it), whatever the client sends.

ALTER TABLE schedules ADD COLUMN created_via TEXT NOT NULL DEFAULT 'app'
    CHECK (created_via IN ('app', 'mcp'));
ALTER TABLE schedules ADD COLUMN approval_state TEXT NOT NULL DEFAULT 'approved'
    CHECK (approval_state IN ('approved', 'pending'));
-- An agent's retry key: a second create with the same key returns the first schedule.
ALTER TABLE schedules ADD COLUMN idempotency_key TEXT;

CREATE UNIQUE INDEX schedules_idempotency_key ON schedules (idempotency_key)
    WHERE idempotency_key IS NOT NULL AND deleted_at IS NULL;
-- The agents' cap counts their live schedules.
CREATE INDEX schedules_by_creator ON schedules (created_via) WHERE deleted_at IS NULL;
