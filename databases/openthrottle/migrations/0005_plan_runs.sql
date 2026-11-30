-- Plan runs: one execution of a plan, either queued on the daemon's job runner (job_id set) or
-- registered by an interactive agent session that reports its own progress (job_id NULL).
-- Settled runs (COMPLETED, FAILED, CANCELLED, STALE) never change; the CHECK ties that to settled_at.

CREATE TABLE plan_runs (
    id                  TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id             TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    -- Who executes it: an agent driver such as 'claude', or 'stub'.
    driver              TEXT    NOT NULL,
    model               TEXT,
    branch              TEXT,
    -- A filesystem path.
    checkout            TEXT,
    status              TEXT    NOT NULL DEFAULT 'QUEUED' CHECK (status IN (
                            'QUEUED', 'IN_PROGRESS', 'COMPLETED', 'FAILED', 'CANCELLED', 'STALE')),
    -- How many times an executor started it; more than one means it survived a crash.
    attempts            INTEGER NOT NULL DEFAULT 0,
    -- The durable stop request: the executor polls it at each boundary.
    cancel_requested_at INTEGER,
    last_heartbeat_at   INTEGER,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    settled_at          INTEGER,
    head_sha            TEXT,
    pr_number           INTEGER CHECK (pr_number IS NULL OR pr_number > 0),
    settled_reason      TEXT,
    -- The job that executes it. Pruning old jobs must not take the run's history with it.
    job_id              TEXT    REFERENCES jobs (id) ON DELETE SET NULL,
    CHECK ((status IN ('COMPLETED', 'FAILED', 'CANCELLED', 'STALE')) = (settled_at IS NOT NULL))
) STRICT;

-- "A plan's runs, newest first".
CREATE INDEX plan_runs_by_plan ON plan_runs (plan_id, created_at DESC, id DESC);
CREATE UNIQUE INDEX plan_runs_by_job ON plan_runs (job_id) WHERE job_id IS NOT NULL;
