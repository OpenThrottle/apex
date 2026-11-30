-- The leased jobs table that replaces BullMQ (crates/jobs). A worker claims a job by setting its
-- lease; a job whose lease expired while RUNNING is claimable again, which is how work survives a
-- crash mid-run.

CREATE TABLE jobs (
    id               TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    kind             TEXT    NOT NULL,
    payload          TEXT    NOT NULL CHECK (json_valid(payload)),
    status           TEXT    NOT NULL DEFAULT 'QUEUED' CHECK (status IN (
                         'QUEUED', 'RUNNING', 'COMPLETED', 'FAILED')),
    attempts         INTEGER NOT NULL DEFAULT 0,
    max_attempts     INTEGER NOT NULL DEFAULT 5,
    lease_owner      TEXT,
    lease_expires_at INTEGER,
    run_after        INTEGER NOT NULL,
    last_error       TEXT,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT;

-- Only open jobs are ever scanned for a claim.
CREATE INDEX jobs_claimable ON jobs (run_after) WHERE status IN ('QUEUED', 'RUNNING');
