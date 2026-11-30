-- Work sessions, plan output and plan messages. All three belong to a plan and go with it.

-- The spans in which an agent works on one task.
CREATE TABLE work_sessions (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id    TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    task_id    TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    model      TEXT,
    started_at INTEGER NOT NULL,
    ended_at   INTEGER
) STRICT;

CREATE INDEX work_sessions_by_plan ON work_sessions (plan_id, started_at, id);
CREATE INDEX work_sessions_by_task ON work_sessions (task_id);
-- At most one open session per plan: beginning a task ends the previous one.
CREATE UNIQUE INDEX work_sessions_one_open ON work_sessions (plan_id) WHERE ended_at IS NULL;

-- The narration a running plan appends. id is the cursor a reader resumes from; AUTOINCREMENT so
-- it is never reused after a delete.
CREATE TABLE plan_output (
    id         INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    plan_id    TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    -- Output outlives the task that wrote it, as the plan's.
    task_id    TEXT    REFERENCES tasks (id) ON DELETE SET NULL,
    iteration  INTEGER,
    content    TEXT    NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX plan_output_by_plan ON plan_output (plan_id, id);
CREATE INDEX plan_output_by_task ON plan_output (task_id) WHERE task_id IS NOT NULL;

-- What a human tells a plan. Plan-scoped, not run-scoped: a message left pending when a run stops
-- goes to the plan's next run.
CREATE TABLE plan_messages (
    id                   TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id              TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    kind                 TEXT    NOT NULL CHECK (kind IN ('STEER', 'QUEUE')),
    body                 TEXT    NOT NULL CHECK (length(trim(body)) > 0),
    status               TEXT    NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'DELIVERED')),
    delivered_to_run_id  TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    delivered_to_task_id TEXT    REFERENCES tasks (id) ON DELETE SET NULL,
    created_at           INTEGER NOT NULL,
    delivered_at         INTEGER,
    CHECK ((status = 'DELIVERED') = (delivered_at IS NOT NULL))
) STRICT;

-- The claim reads a plan's pending messages.
CREATE INDEX plan_messages_pending ON plan_messages (plan_id, created_at) WHERE status = 'PENDING';
